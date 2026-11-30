//! Mediciones de nido (PLAN.md §2.1 y aceptación de W1-6). Cada prueba corre en un proceso
//! propio para que la RAM y las cachés de una no ensucien a la otra; `run.sh` las encadena.
//!
//! Pruebas:
//! - `base`: RSS de un proceso vacío.
//! - `cosmic`, `skia` (feature `a`): la pila descartada.
//! - `parley`, `vello` (feature `b`): la pila elegida, usada directo.
//! - `frio-fontique` (`b`), `frio-cosmic` (`a`): arranque en frío del sistema de fuentes. Antes
//!   de medir saca de la caché de páginas del kernel las fuentes y las cachés de fontconfig con
//!   `posix_fadvise(DONTNEED)` (no hace falta ser root y no escribe nada). Solo se puede
//!   verificar el desalojo de los archivos propios (ver [`evict_fonts`]).
//! - `filas [vello|skia] [escala]` (`px`): 50 filas visibles ya cacheadas con la API de nido-px.
//! - `px-texto` (`px`): 2000 nombres con `TextEngine::layout`, con la caché vacía y llena.
//! - `icono` (`px`): iconos del tema del usuario (con `px-svg`, también los SVG).
//! - `app-10k`, `app-scroll`, `app-pintar` (`app`): la app entera sin compositor (ver
//!   `app.rs`); las usa `presupuestos.sh`.

#[cfg(feature = "app")]
mod app;

use std::path::{Path, PathBuf};
#[cfg(feature = "px")]
use std::time::Duration;
#[cfg(any(feature = "a", feature = "b", feature = "px"))]
use std::time::Instant;

fn rss() -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS"))
                .and_then(|l| l.split_whitespace().nth(1).map(|v| format!("{v} kB")))
        })
        .unwrap_or_else(|| "?".into())
}

#[allow(dead_code)]
fn names() -> Vec<String> {
    (0..2000).map(|i| format!("Documento_{i} año Ñandú 文件夹 📁 تقرير {}.pdf", i * 7)).collect()
}

#[allow(dead_code)]
const W: u16 = 1920;
#[allow(dead_code)]
const H: u16 = 1080;

// ---------------------------------------------------------------- caché de páginas en frío

/// Archivos regulares bajo `dir` (sin seguir enlaces a carpetas, para no dar vueltas).
fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            walk(&e.path(), out);
        } else if ft.is_file() {
            out.push(e.path());
        }
    }
}

/// Páginas residentes y totales de un archivo (mmap + mincore; no lee el archivo).
fn resident(fd: libc::c_int, len: usize) -> (usize, usize) {
    if len == 0 {
        return (0, 0);
    }
    // SAFETY: mapeo de solo lectura de un archivo abierto; se desmapea antes de salir y nunca
    // se lee su memoria (mincore solo consulta la tabla de páginas).
    unsafe {
        let page = libc::sysconf(libc::_SC_PAGESIZE).max(4096) as usize;
        let pages = len.div_ceil(page);
        let p = libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, fd, 0);
        if p == libc::MAP_FAILED {
            return (0, pages);
        }
        let mut vec = vec![0u8; pages];
        let r = libc::mincore(p, len, vec.as_mut_ptr());
        libc::munmap(p, len);
        if r != 0 {
            return (0, pages);
        }
        (vec.iter().filter(|b| **b & 1 == 1).count(), pages)
    }
}

/// Saca de la caché de páginas las fuentes y las cachés de fontconfig.
///
/// El kernel solo deja verificar la residencia (mincore/cachestat) de archivos propios: para
/// los de root (`/usr/share/fonts`, `/var/cache/fontconfig`) `mincore` informa todo como
/// residente y `cachestat` da EPERM. Por eso se informa por separado: lo propio se verifica,
/// lo de root se intenta pero no se puede comprobar.
fn evict_fonts() -> String {
    use std::os::unix::fs::MetadataExt;
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let dirs = [
        PathBuf::from("/usr/share/fonts"),
        PathBuf::from("/usr/local/share/fonts"),
        home.join(".local/share/fonts"),
        home.join(".fonts"),
        PathBuf::from("/var/cache/fontconfig"),
        home.join(".cache/fontconfig"),
        PathBuf::from("/etc/fonts"),
    ];
    let mut files = Vec::new();
    for d in &dirs {
        walk(d, &mut files);
    }
    // SAFETY: getuid no falla ni tiene efectos.
    let uid = unsafe { libc::getuid() };
    let (mut own_n, mut own_mb, mut own_before, mut own_after, mut own_total) = (0usize, 0u64, 0usize, 0usize, 0usize);
    let (mut root_n, mut root_mb) = (0usize, 0u64);
    for f in &files {
        let Ok(file) = std::fs::File::open(f) else { continue };
        let Ok(meta) = file.metadata() else { continue };
        let len = meta.len() as usize;
        use std::os::fd::AsRawFd;
        let fd = file.as_raw_fd();
        let own = meta.uid() == uid;
        if own {
            let (r, t) = resident(fd, len);
            own_before += r;
            own_total += t;
            own_n += 1;
            own_mb += len as u64;
        } else {
            root_n += 1;
            root_mb += len as u64;
        }
        // SAFETY: solo un consejo al kernel sobre un descriptor abierto de solo lectura.
        unsafe {
            libc::posix_fadvise(fd, 0, 0, libc::POSIX_FADV_DONTNEED);
        }
        if own {
            own_after += resident(fd, len).0;
        }
    }
    let pct = |n: usize| if own_total == 0 { 0.0 } else { n as f64 * 100.0 / own_total as f64 };
    format!(
        "propios {own_n} archivos ({:.1} MB) residentes {:.1}% → {:.1}% (verificado); de root {root_n} archivos ({:.0} MB) desalojo pedido, no verificable sin root",
        own_mb as f64 / 1048576.0,
        pct(own_before),
        pct(own_after),
        root_mb as f64 / 1048576.0
    )
}

fn report_evict() {
    println!("caché de páginas: {}", evict_fonts());
}

// ---------------------------------------------------------------- pila a: cosmic-text + tiny-skia

#[cfg(feature = "a")]
fn cosmic() {
    use cosmic_text::{Attrs, Buffer, Color, FontSystem, Metrics, Shaping, SwashCache};
    let t = Instant::now();
    let mut fs = FontSystem::new();
    println!("cosmic init: {:?}  rss {}", t.elapsed(), rss());
    let mut cache = SwashCache::new();
    let t = Instant::now();
    let mut px = 0u64;
    for n in names() {
        let mut b = Buffer::new(&mut fs, Metrics::new(14.0, 18.0));
        b.set_size(Some(600.0), Some(20.0));
        b.set_text(&n, &Attrs::new(), Shaping::Advanced, None);
        b.shape_until_scroll(&mut fs, false);
        b.draw(&mut fs, &mut cache, Color::rgb(255, 255, 255), |_, _, _, _, _| px += 1);
    }
    println!("cosmic 2000 lineas (shape+raster): {:?}  rss {}  px {}", t.elapsed(), rss(), px);
}

#[cfg(feature = "a")]
fn frio_cosmic() {
    report_evict();
    let t = Instant::now();
    let fs = cosmic_text::FontSystem::new();
    println!("frio cosmic init: {:?}  rss {}  ({} caras)", t.elapsed(), rss(), fs.db().len());
}

#[cfg(feature = "a")]
fn skia() {
    use tiny_skia::*;
    let Some(mut pm) = Pixmap::new(W as u32, H as u32) else { return };
    let mut p = Paint { anti_alias: true, ..Default::default() };
    let t = Instant::now();
    for frame in 0..10u8 {
        pm.fill(Color::from_rgba8(20, 20, 24, 255));
        for i in 0..2000 {
            let x = (i % 40) as f32 * 48.0;
            let y = (i / 40) as f32 * 21.0;
            p.set_color_rgba8(80, 90 + (i % 100) as u8, 200, 255 - frame);
            let mut pb = PathBuilder::new();
            let (w, h, r) = (44.0f32, 18.0f32, 4.0f32);
            pb.move_to(x + r, y);
            pb.line_to(x + w - r, y);
            pb.quad_to(x + w, y, x + w, y + r);
            pb.line_to(x + w, y + h - r);
            pb.quad_to(x + w, y + h, x + w - r, y + h);
            pb.line_to(x + r, y + h);
            pb.quad_to(x, y + h, x, y + h - r);
            pb.line_to(x, y + r);
            pb.quad_to(x, y, x + r, y);
            pb.close();
            if let Some(path) = pb.finish() {
                pm.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
            }
        }
    }
    println!("tiny-skia 1920x1080, 2000 rect. redondeados: {:?}/cuadro  rss {}", t.elapsed() / 10, rss());
}

// ---------------------------------------------------------------- pila b: parley + vello_cpu

#[cfg(feature = "b")]
fn parley_bench() {
    use parley::{FontContext, Layout, LayoutContext, StyleProperty};
    let t = Instant::now();
    let mut fcx = FontContext::new();
    let mut lcx: LayoutContext<()> = LayoutContext::new();
    println!("parley init: {:?}  rss {}", t.elapsed(), rss());
    let t = Instant::now();
    let mut g = 0usize;
    for n in names() {
        let mut b = lcx.ranged_builder(&mut fcx, &n, 1.0, true);
        b.push_default(StyleProperty::FontSize(14.0));
        let mut l: Layout<()> = b.build(&n);
        l.break_all_lines(Some(600.0));
        for line in l.lines() {
            for it in line.items() {
                if let parley::PositionedLayoutItem::GlyphRun(r) = it {
                    g += r.glyphs().count();
                }
            }
        }
    }
    println!("parley 2000 lineas (solo shape+layout): {:?}  rss {}  glifos {}", t.elapsed(), rss(), g);
}

#[cfg(feature = "b")]
fn frio_fontique() {
    use parley::{FontContext, Layout, LayoutContext, StyleProperty};
    report_evict();
    let t = Instant::now();
    let mut fcx = FontContext::new();
    let init = t.elapsed();
    // Contar familias obliga a fontique a enumerar todo lo que conoce.
    let t = Instant::now();
    let fams = fcx.collection.family_names().count();
    let enumerar = t.elapsed();
    let mut lcx: LayoutContext<()> = LayoutContext::new();
    let n = "Documento año Ñandú 文件夹 📁 تقرير.pdf";
    let t = Instant::now();
    let mut b = lcx.ranged_builder(&mut fcx, n, 1.0, true);
    b.push_default(StyleProperty::FontSize(14.0));
    let mut l: Layout<()> = b.build(n);
    l.break_all_lines(None);
    let primera = t.elapsed();
    println!(
        "frio fontique: init {init:?}, enumerar {fams} familias {enumerar:?}, primer layout mixto {primera:?} (carga las fuentes que usa)  rss {}",
        rss()
    );
}

#[cfg(feature = "b")]
fn vello() {
    use vello_cpu::{
        Pixmap, RenderContext, RenderSettings, Resources,
        color::AlphaColor,
        kurbo::{Rect, RoundedRect, Shape},
    };
    let settings = RenderSettings { num_threads: 0, ..Default::default() };
    let mut ctx = RenderContext::new_with(W, H, settings);
    let mut res = Resources::new();
    let mut pm = Pixmap::new(W, H);
    let t = Instant::now();
    for frame in 0..10u8 {
        ctx.reset();
        ctx.set_paint(AlphaColor::from_rgba8(20, 20, 24, 255));
        ctx.fill_rect(&Rect::new(0., 0., W as f64, H as f64));
        for i in 0..2000 {
            let x = (i % 40) as f64 * 48.0;
            let y = (i / 40) as f64 * 21.0;
            ctx.set_paint(AlphaColor::from_rgba8(80, 90 + (i % 100) as u8, 200, 255 - frame));
            ctx.fill_path(&RoundedRect::new(x, y, x + 44., y + 18., 4.).to_path(0.1));
        }
        ctx.flush();
        ctx.render(&mut pm, &mut res);
    }
    println!("vello_cpu 1920x1080, 2000 rect. redondeados: {:?}/cuadro (un hilo)  rss {}", t.elapsed() / 10, rss());
}

// ---------------------------------------------------------------- nido-px

#[cfg(feature = "px")]
fn mediana(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

#[cfg(feature = "px")]
fn estilo(size: f32, align: nido_px::Align) -> nido_px::TextStyle {
    nido_px::TextStyle {
        family: std::sync::Arc::from(""),
        size,
        weight: nido_px::Weight::REGULAR,
        italic: false,
        align,
        overflow: nido_px::Overflow::EllipsisEnd,
        max_lines: 1,
    }
}

/// 50 filas de lista (fondo, selección, icono, nombre, tamaño, fecha, separador) con los
/// layouts y el icono ya en caché. Devuelve la mediana del cuadro entero y la de una fila.
#[cfg(feature = "px")]
fn filas_con(backend: nido_px::Backend, scale: f32) -> (Duration, Duration, usize) {
    use nido_core::geom::{Point, Rect};
    use nido_px::{Align, Canvas, Color, Filter, TextEngine};
    let theme = nido_theme::Theme::default();
    let k = &theme.colors;
    let row = theme.metrics.row_height;
    let (w, h) = (1000.0f32, 50.0 * row);
    let mut cv = Canvas::new(backend, (w * scale) as u32, (h * scale) as u32, scale);
    let mut te = TextEngine::new(&theme.font);
    let side = (20.0 * scale) as u32;
    let data: Vec<u8> = (0..side * side).flat_map(|i| [(i % 255) as u8, 120, 200, 255]).collect();
    let Some(icon) = nido_core::image::Rgba::new(side, side, data).map(std::sync::Arc::new) else {
        return (Duration::ZERO, Duration::ZERO, 0);
    };
    let ic = cv.upload(&icon);
    let st = estilo(13.0, Align::Start);
    let dim = estilo(11.0, Align::End);
    let filas: Vec<_> = (0..50)
        .map(|i| {
            let n = format!("Documento_{i} año Ñandú 文件夹 📁 تقرير {}.pdf", i * 7);
            (
                te.layout(&n, &st, Some(520.0), scale),
                te.layout(&format!("{} KB", i * 131), &dim, Some(90.0), scale),
                te.layout(&format!("{:02}/11/2026 10:{:02}", i % 28 + 1, i % 60), &dim, Some(140.0), scale),
            )
        })
        .collect();
    let dibujar = |cv: &mut Canvas| {
        cv.fill_rect(Rect::new(0.0, 0.0, w, h), k.bg);
        for (i, (n, s, d)) in filas.iter().enumerate() {
            let y = i as f32 * row;
            if i % 7 == 3 {
                cv.fill_rounded(Rect::new(4.0, y + 1.0, w - 8.0, row - 2.0), theme.metrics.radius_small, k.selection);
            } else if i % 2 == 1 {
                cv.fill_rect(Rect::new(0.0, y, w, row), k.hover);
            }
            cv.image(&ic, Rect::new(10.0, y + 4.0, 20.0, 20.0), Filter::Smooth, 1.0);
            let ty = y + (row - n.size.h) / 2.0;
            cv.text(n, Point::new(38.0, ty), k.fg);
            cv.text(s, Point::new(600.0, ty), k.fg_dim);
            cv.text(d, Point::new(700.0, ty), k.fg_dim);
            cv.line(Point::new(0.0, y + row), Point::new(w, y + row), 1.0, Color::rgba(255, 255, 255, 10));
        }
    };
    // Primer cuadro: rasteriza los textos (no cuenta: es el costo de la primera vez).
    cv.begin(&[]);
    dibujar(&mut cv);
    cv.finish();
    let mut todo = Vec::new();
    for _ in 0..40 {
        let t = Instant::now();
        cv.begin(&[]);
        dibujar(&mut cv);
        cv.finish();
        todo.push(t.elapsed());
    }
    let mut una = Vec::new();
    for f in 0..40 {
        let t = Instant::now();
        cv.begin(&[Rect::new(0.0, (f % 50) as f32 * row, w, row)]);
        dibujar(&mut cv);
        cv.finish();
        una.push(t.elapsed());
    }
    (mediana(todo), mediana(una), cv.text_cache_bytes())
}

#[cfg(feature = "px")]
fn filas() {
    use nido_px::Backend;
    let b = match std::env::args().nth(2).as_deref() {
        Some("skia") => Backend::TinySkia,
        _ => Backend::Vello,
    };
    let s: f32 = std::env::args().nth(3).and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let (todo, una, bytes) = filas_con(b, s);
    println!(
        "nido-px 50 filas cacheadas ({b:?}, escala {s}, {}x{} px): cuadro {todo:?}, una fila dañada {una:?}, textos rasterizados {:.1} MB  rss {}",
        (1000.0 * s) as u32,
        (1400.0 * s) as u32,
        bytes as f64 / 1048576.0,
        rss()
    );
}

#[cfg(feature = "px")]
fn px_texto() {
    use nido_px::{Align, TextEngine};
    let theme = nido_theme::Theme::default();
    let t = Instant::now();
    let mut te = TextEngine::new(&theme.font);
    let init = t.elapsed();
    let st = estilo(13.0, Align::Start);
    let ns = names();
    // El primer layout inicia fontique y carga las fuentes de los cuatro sistemas de escritura.
    let t = Instant::now();
    te.layout("Documento año Ñandú 文件夹 📁 تقرير.pdf", &st, None, 1.0);
    let primero = t.elapsed();
    let medir = |te: &mut TextEngine, w: Option<f32>| {
        let t = Instant::now();
        for n in &ns {
            te.layout(n, &st, w, 1.0);
        }
        t.elapsed()
    };
    let entero = medir(&mut te, None);
    let corte = medir(&mut te, Some(200.0));
    let lleno = medir(&mut te, Some(200.0));
    println!(
        "nido-px TextEngine: new {init:?}; primer layout (inicia fontique) {primero:?}; 2000 nombres enteros {entero:?} ({:.0} µs/nombre); con elipsis a 200 px {corte:?} ({:.0} µs/nombre); con la caché llena {lleno:?}  rss {}",
        entero.as_micros() as f64 / 2000.0,
        corte.as_micros() as f64 / 2000.0,
        rss()
    );
}

/// Busca y carga iconos del tema del usuario (así el código de iconos, y resvg con `px-svg`,
/// queda dentro del binario y su tamaño se puede medir).
#[cfg(feature = "px")]
fn icono() {
    let t = Instant::now();
    let mut ic = nido_px::Icons::new("");
    let mut ok = 0;
    for n in ["folder", "user-home", "folder-documents", "text-x-generic", "image-x-generic", "user-trash"] {
        ok += ic.get(n, 48).is_some() as usize;
    }
    for m in ["image/png", "application/pdf", "text/plain", "audio/mpeg", "application/zip"] {
        ok += ic.for_mime(m, 24).is_some() as usize;
    }
    let frio = t.elapsed();
    let t = Instant::now();
    let _ = ic.get("folder", 48);
    println!(
        "iconos (tema {:?}): 11 búsquedas, {ok} encontradas, {frio:?}; repetida (caché) {:?}  rss {}",
        ic.theme_name(),
        t.elapsed(),
        rss()
    );
}

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_default();
    match arg.as_str() {
        #[cfg(feature = "a")]
        "cosmic" => cosmic(),
        #[cfg(feature = "a")]
        "skia" => skia(),
        #[cfg(feature = "a")]
        "frio-cosmic" => frio_cosmic(),
        #[cfg(feature = "b")]
        "parley" => parley_bench(),
        #[cfg(feature = "b")]
        "vello" => vello(),
        #[cfg(feature = "b")]
        "frio-fontique" => frio_fontique(),
        #[cfg(feature = "px")]
        "filas" => filas(),
        #[cfg(feature = "px")]
        "px-texto" => px_texto(),
        #[cfg(feature = "px")]
        "icono" => icono(),
        #[cfg(feature = "app")]
        "app-10k" => app::diez_mil(),
        #[cfg(feature = "app")]
        "app-scroll" => app::scroll(),
        #[cfg(feature = "app")]
        "app-pintar" => app::pintar(),
        "evict" => report_evict(),
        _ => println!("base rss {}", rss()),
    }
}
