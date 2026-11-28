//! La lámina de prueba (rect. redondeados, sombras, texto con elipsis, iconos, imagen) y la
//! medición de 50 filas visibles ya cacheadas.
//!
//! Escribe `docs/shots/ola-1/px-lamina.png` (vello) y `px-lamina-tinyskia.png`.

mod comun;

use comun::{font, gradient, shots_dir, style};
use nido_core::geom::{Point, Rect};
use nido_px::{Align, Backend, Canvas, Color, Filter, Icons, Overflow, TextEngine, TextStyle, Weight};
use std::time::{Duration, Instant};

fn lamina(backend: Backend, scale: f32) -> Canvas {
    let theme = nido_theme::Theme::default();
    let k = &theme.colors;
    let (w, h) = (760.0, 520.0);
    let mut cv = Canvas::new(backend, (w * scale) as u32, (h * scale) as u32, scale);
    let mut te = TextEngine::new(&theme.font);
    let mut icons = Icons::new("");
    cv.begin(&[]);
    cv.fill_rect(Rect::new(0.0, 0.0, w, h), k.bg);

    // Barra lateral.
    cv.fill_rect(Rect::new(0.0, 0.0, 180.0, h), k.surface);
    let title = TextStyle { weight: Weight::BOLD, ..style(15.0) };
    let t = te.layout("nido-px · lámina", &title, Some(160.0), scale);
    cv.text(&t, Point::new(12.0, 12.0), k.fg);
    let places = [
        ("Inicio", "user-home"),
        ("Documentos", "folder-documents"),
        ("Descargas", "folder-download"),
        ("Imágenes", "folder-pictures"),
        ("Papelera", "user-trash"),
    ];
    for (i, (name, icon)) in places.iter().enumerate() {
        let y = 48.0 + i as f32 * 30.0;
        if i == 1 {
            cv.fill_rounded(Rect::new(6.0, y, 168.0, 28.0), theme.metrics.radius_small, k.selection);
        }
        if let Some(img) = icons.get(icon, (20.0 * scale) as u32) {
            let hdl = cv.upload(&img);
            cv.image(&hdl, Rect::new(14.0, y + 4.0, 20.0, 20.0), Filter::Smooth, 1.0);
        }
        let l = te.layout(name, &style(13.0), Some(120.0), scale);
        cv.text(&l, Point::new(42.0, y + (28.0 - l.size.h) / 2.0), if i == 1 { k.selection_fg } else { k.fg });
    }
    cv.line(Point::new(180.0, 0.0), Point::new(180.0, h), 1.0, k.border);

    // Lista con elipsis al final y en el medio.
    let names = [
        ("informe-anual-de-actividades-de-la-cooperativa-2026-version-final.pdf", "application/pdf"),
        ("Fotografía de las vacaciones en la playa con la familia.jpeg", "image/jpeg"),
        ("文件夹 中文名字很长的文件 测试.txt", "text/plain"),
        ("تقرير المبيعات السنوي.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        ("📁 música para el viaje ✈️.mp3", "audio/mpeg"),
        ("archivo.zip", "application/zip"),
    ];
    let mut mid = style(13.0);
    mid.overflow = Overflow::EllipsisMiddle;
    let mut dim = style(11.0);
    dim.align = Align::End;
    for (i, (name, mime)) in names.iter().enumerate() {
        let y = 20.0 + i as f32 * 28.0;
        if i % 2 == 1 {
            cv.fill_rect(Rect::new(190.0, y, 560.0, 28.0), k.hover);
        }
        if let Some(img) = icons.for_mime(mime, (20.0 * scale) as u32) {
            let hdl = cv.upload(&img);
            cv.image(&hdl, Rect::new(198.0, y + 4.0, 20.0, 20.0), Filter::Smooth, 1.0);
        }
        let end = te.layout(name, &style(13.0), Some(200.0), scale);
        cv.text(&end, Point::new(226.0, y + (28.0 - end.size.h) / 2.0), k.fg);
        let m = te.layout(name, &mid, Some(200.0), scale);
        cv.text(&m, Point::new(436.0, y + (28.0 - m.size.h) / 2.0), k.fg);
        let sz = te.layout(&format!("{} KB", (i + 1) * 317), &dim, Some(90.0), scale);
        cv.text(&sz, Point::new(650.0, y + (28.0 - sz.size.h) / 2.0), k.fg_dim);
    }

    // Tarjeta con sombra (diálogo), borde e imagen.
    let card = Rect::new(210.0, 210.0, 300.0, 180.0);
    cv.shadow(card.translate(0.0, 6.0), theme.metrics.radius, 24.0, k.shadow);
    cv.fill_rounded(card, theme.metrics.radius, k.surface_alt);
    cv.stroke_rounded(card, theme.metrics.radius, 1.0, k.border);
    let t = te.layout("Renombrar", &title, None, scale);
    cv.text(&t, Point::new(226.0, 224.0), k.fg);
    let field = Rect::new(226.0, 256.0, 268.0, 30.0);
    cv.fill_rounded(field, theme.metrics.radius_small, k.bg);
    cv.stroke_rounded(field, theme.metrics.radius_small, 2.0, k.accent);
    let txt = "foto-de-la-playa.jpeg";
    let l = te.layout(txt, &style(13.0), Some(250.0), scale);
    let (x0, x1) = (l.x_for_index(0), l.x_for_index(txt.rfind('.').unwrap_or(0)));
    cv.fill_rect(Rect::new(234.0 + x0, 262.0, x1 - x0, 18.0), k.selection);
    cv.text(&l, Point::new(234.0, 256.0 + (30.0 - l.size.h) / 2.0), k.fg);
    cv.fill_rect(Rect::new(234.0 + x1, 262.0, 1.0, 18.0), k.accent);
    let img = gradient(160, 100);
    let hdl = cv.upload(&img);
    cv.clip_push(Rect::new(226.0, 298.0, 120.0, 80.0), 10.0);
    cv.image(&hdl, Rect::new(226.0, 298.0, 120.0, 80.0), Filter::Smooth, 1.0);
    cv.clip_pop();
    let mut wrap = style(12.0);
    wrap.overflow = Overflow::Wrap;
    wrap.max_lines = 3;
    let p = te.layout(
        "Imagen recortada con esquinas redondeadas. Este párrafo se parte en líneas y se corta con elipsis en la tercera.",
        &wrap,
        Some(140.0),
        scale,
    );
    cv.text(&p, Point::new(356.0, 300.0), k.fg_dim);
    let ok = Rect::new(410.0, 352.0, 84.0, 28.0);
    cv.fill_rounded(ok, 14.0, k.accent);
    let mut center = style(13.0);
    center.align = Align::Center;
    center.weight = Weight::MEDIUM;
    let b = te.layout("Aceptar", &center, Some(84.0), scale);
    cv.text(&b, Point::new(ok.x, ok.y + (28.0 - b.size.h) / 2.0), k.accent_fg);

    // Muestras de color y tamaños.
    let sw = [k.accent, k.danger, k.warning, k.success, k.selection, k.border];
    for (i, col) in sw.iter().enumerate() {
        let r = Rect::new(530.0 + (i % 3) as f32 * 72.0, 220.0 + (i / 3) as f32 * 60.0, 60.0, 48.0);
        cv.shadow(r.translate(0.0, 3.0), 10.0, 10.0, k.shadow);
        cv.fill_rounded(r, 10.0, *col);
    }
    for (i, s) in [9.0f32, 11.0, 13.0, 16.0, 20.0, 26.0].iter().enumerate() {
        let st = TextStyle { italic: i % 2 == 1, ..style(*s) };
        let l = te.layout(&format!("{s} px Ñandú"), &st, Some(240.0), scale);
        cv.text(
            &l,
            Point::new(530.0 + (i % 2) as f32 * 0.0, 360.0 + i as f32 * 0.0 + [0.0, 14.0, 30.0, 48.0, 70.0, 96.0][i]),
            k.fg,
        );
    }
    let mut italic = style(12.0);
    italic.italic = true;
    let n = te.layout("Escala del lienzo: ".to_string().as_str(), &italic, None, scale);
    cv.text(&n, Point::new(196.0, 480.0), k.fg_dim);
    let n2 = te.layout(&format!("{scale}× · backend {backend:?}"), &style(12.0), None, scale);
    cv.text(&n2, Point::new(196.0 + n.size.w, 480.0), k.fg_dim);
    cv.finish();
    cv
}

#[test]
fn lamina_de_prueba() {
    let dir = shots_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let v = lamina(Backend::Vello, 1.25);
    v.save_png(&dir.join("px-lamina.png")).expect("guardar lámina");
    let s = lamina(Backend::TinySkia, 1.25);
    s.save_png(&dir.join("px-lamina-tinyskia.png")).expect("guardar lámina tiny-skia");
    // Los dos backends dibujan casi lo mismo.
    let diff: u64 = v.pixels().iter().zip(s.pixels()).map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs() as u64).sum();
    let mean = diff as f64 / v.pixels().len() as f64;
    eprintln!("diferencia media vello/tiny-skia: {mean:.3} por canal");
    assert!(mean < 3.0);
}

/// Una fila de la vista de lista: fondo, icono y tres textos.
struct Fila {
    nombre: nido_px::TextLayout,
    tam: nido_px::TextLayout,
    fecha: nido_px::TextLayout,
    icono: nido_px::ImageHandle,
    sel: bool,
}

/// Mide 50 filas visibles con todo en caché (layouts e iconos subidos). Devuelve la mediana.
pub fn medir_50_filas(backend: Backend, scale: f32, frames: usize) -> (Duration, Duration) {
    let theme = nido_theme::Theme::default();
    let k = &theme.colors;
    let row = theme.metrics.row_height;
    let (w, h) = (1000.0f32, 50.0 * row);
    let mut cv = Canvas::new(backend, (w * scale) as u32, (h * scale) as u32, scale);
    let mut te = TextEngine::new(&font());
    let mut dim = style(11.0);
    dim.align = Align::End;
    let icon = gradient((20.0 * scale) as u32, (20.0 * scale) as u32);
    let filas: Vec<Fila> = (0..50)
        .map(|i| {
            let n = format!("Documento_{i} año Ñandú 文件夹 📁 تقرير {}.pdf", i * 7);
            Fila {
                nombre: te.layout(&n, &style(13.0), Some(520.0), scale),
                tam: te.layout(&format!("{} KB", i * 131), &dim, Some(90.0), scale),
                fecha: te.layout(&format!("{:02}/11/2026 10:{:02}", i % 28 + 1, i % 60), &dim, Some(140.0), scale),
                icono: cv.upload(&icon),
                sel: i % 7 == 3,
            }
        })
        .collect();
    let mut times = Vec::with_capacity(frames);
    for f in 0..frames + 3 {
        let t = Instant::now();
        cv.begin(&[]);
        cv.fill_rect(Rect::new(0.0, 0.0, w, h), k.bg);
        for (i, r) in filas.iter().enumerate() {
            let y = i as f32 * row;
            if r.sel {
                cv.fill_rounded(Rect::new(4.0, y + 1.0, w - 8.0, row - 2.0), theme.metrics.radius_small, k.selection);
            } else if i % 2 == 1 {
                cv.fill_rect(Rect::new(0.0, y, w, row), k.hover);
            }
            cv.image(&r.icono, Rect::new(10.0, y + 4.0, 20.0, 20.0), Filter::Smooth, 1.0);
            let ty = y + (row - r.nombre.size.h) / 2.0;
            cv.text(&r.nombre, Point::new(38.0, ty), k.fg);
            cv.text(&r.tam, Point::new(600.0, ty), k.fg_dim);
            cv.text(&r.fecha, Point::new(700.0, ty), k.fg_dim);
            cv.line(Point::new(0.0, y + row), Point::new(w, y + row), 1.0, Color::rgba(255, 255, 255, 10));
        }
        cv.finish();
        if f >= 3 {
            times.push(t.elapsed());
        }
    }
    times.sort();
    // Además: una sola fila dañada (lo normal al mover el cursor).
    let mut one = Vec::new();
    for f in 0..frames + 3 {
        let t = Instant::now();
        let y = (f % 50) as f32 * row;
        cv.begin(&[Rect::new(0.0, y, w, row)]);
        cv.fill_rect(Rect::new(0.0, 0.0, w, h), k.bg);
        for (i, r) in filas.iter().enumerate() {
            let y = i as f32 * row;
            cv.image(&r.icono, Rect::new(10.0, y + 4.0, 20.0, 20.0), Filter::Smooth, 1.0);
            let ty = y + (row - r.nombre.size.h) / 2.0;
            cv.text(&r.nombre, Point::new(38.0, ty), k.fg);
            cv.text(&r.tam, Point::new(600.0, ty), k.fg_dim);
            cv.text(&r.fecha, Point::new(700.0, ty), k.fg_dim);
        }
        cv.finish();
        if f >= 3 {
            one.push(t.elapsed());
        }
    }
    one.sort();
    (times[times.len() / 2], one[one.len() / 2])
}

#[test]
fn cincuenta_filas_cacheadas() {
    let (todo, una) = medir_50_filas(Backend::Vello, 1.0, 20);
    eprintln!("50 filas (vello, escala 1): cuadro entero {todo:?}, una fila dañada {una:?}");
    // El presupuesto (< 4 ms) es para release; en debug solo se informa.
    if !cfg!(debug_assertions) {
        assert!(todo < Duration::from_millis(4), "50 filas tardaron {todo:?}");
    }
}
