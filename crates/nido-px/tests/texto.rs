//! Texto: caché, elipsis, cursor.

mod comun;

use comun::{font, style};
use nido_px::{Align, Overflow, TextEngine};
use std::sync::Arc;

#[test]
fn la_cache_devuelve_el_mismo_layout() {
    let mut te = TextEngine::new(&font());
    let s = style(13.0);
    let a = te.layout("informe.pdf", &s, Some(200.0), 1.0);
    let b = te.layout("informe.pdf", &s, Some(200.0), 1.0);
    assert!(Arc::ptr_eq(&a.inner, &b.inner), "la segunda llamada no debe volver a dar forma");
    assert_eq!(te.cache_len(), 1);
    // Otro ancho u otra escala son otra entrada.
    let c = te.layout("informe.pdf", &s, Some(100.0), 1.0);
    let d = te.layout("informe.pdf", &s, Some(200.0), 2.0);
    assert!(!Arc::ptr_eq(&a.inner, &c.inner));
    assert!(!Arc::ptr_eq(&a.inner, &d.inner));
    assert_eq!(te.cache_len(), 3);
    te.clear_cache();
    assert_eq!(te.cache_len(), 0);
}

#[test]
fn la_cache_respeta_el_limite() {
    let mut te = TextEngine::new(&font());
    te.set_cache_limit(64);
    let s = style(13.0);
    for i in 0..500 {
        te.layout(&format!("archivo-{i}.txt"), &s, None, 1.0);
        assert!(te.cache_len() <= 64);
    }
    // Lo recién usado sigue ahí.
    let a = te.layout("archivo-499.txt", &s, None, 1.0);
    let b = te.layout("archivo-499.txt", &s, None, 1.0);
    assert!(Arc::ptr_eq(&a.inner, &b.inner));
}

#[test]
fn elipsis_al_final() {
    let mut te = TextEngine::new(&font());
    let s = style(13.0);
    let full = te.measure("un nombre de archivo bastante largo para la columna.txt", &s);
    let l = te.layout("un nombre de archivo bastante largo para la columna.txt", &s, Some(120.0), 1.0);
    assert!(l.truncated);
    assert!(l.size.w <= 120.5, "ancho {} > 120", l.size.w);
    assert!(full.w > 200.0);
    // Lo que entra no se corta.
    let c = te.layout("corto.txt", &s, Some(120.0), 1.0);
    assert!(!c.truncated);
    // El índice del final del texto original cae en el borde derecho de la elipsis.
    let n = "un nombre de archivo bastante largo para la columna.txt".len();
    assert!((l.x_for_index(n) - l.size.w).abs() < 1.0);
}

#[test]
fn elipsis_en_el_medio_conserva_la_extension() {
    let mut te = TextEngine::new(&font());
    let mut s = style(13.0);
    s.overflow = Overflow::EllipsisMiddle;
    let name = "fotografia-de-las-vacaciones-en-la-playa-2026.jpeg";
    let l = te.layout(name, &s, Some(130.0), 1.0);
    assert!(l.truncated);
    assert!(l.size.w <= 130.5);
    // El cursor antes de ".jpeg" en el original cae antes del final mostrado.
    let ext = name.rfind('.').unwrap_or(0);
    let x_ext = l.x_for_index(ext);
    assert!(x_ext > 0.0 && x_ext < l.size.w);
    // Volver de x a índice da un byte de la extensión.
    let i = l.index_for_x(l.size.w - 2.0);
    assert!(i >= ext, "índice {i} debería estar en la extensión (>= {ext})");
}

#[test]
fn varias_lineas_con_limite() {
    let mut te = TextEngine::new(&font());
    let mut s = style(13.0);
    s.overflow = Overflow::Wrap;
    s.max_lines = 2;
    let l = te.layout(
        "un nombre muy largo que en la cuadrícula ocupa más de dos líneas de texto seguro",
        &s,
        Some(90.0),
        1.0,
    );
    assert!(l.truncated);
    let one = te.layout("x", &style(13.0), None, 1.0);
    assert!(l.size.h > one.size.h * 1.5 && l.size.h < one.size.h * 2.5, "alto {} (una línea {})", l.size.h, one.size.h);
}

#[test]
fn cursor_ida_y_vuelta() {
    let mut te = TextEngine::new(&font());
    let s = style(14.0);
    let t = "Año ñandú";
    let l = te.layout(t, &s, None, 1.0);
    let mut last = -1.0;
    for (i, _) in t.char_indices() {
        let x = l.x_for_index(i);
        assert!(x > last, "x crece con el índice");
        last = x;
        assert_eq!(l.index_for_x(x + 0.1), i, "x→índice→x en {i}");
    }
    assert!((l.x_for_index(t.len()) - l.size.w).abs() < 0.5);
    assert_eq!(l.index_for_x(-10.0), 0);
    assert_eq!(l.index_for_x(10_000.0), t.len());
}

#[test]
fn escala_y_alineacion() {
    let mut te = TextEngine::new(&font());
    let s = style(13.0);
    let a = te.layout("Documentos", &s, None, 1.0);
    let b = te.layout("Documentos", &s, None, 2.0);
    // El tamaño lógico casi no cambia con la escala.
    assert!((a.size.w - b.size.w).abs() < 2.0, "{} vs {}", a.size.w, b.size.w);
    let mut c = style(13.0);
    c.align = Align::Center;
    let l = te.layout("ab", &c, Some(200.0), 1.0);
    assert_eq!(l.size.w, 200.0);
    assert!(l.x_for_index(0) > 50.0, "centrado: arranca lejos del borde");
    assert!(a.baseline > 0.0 && a.baseline < a.size.h);
}

#[test]
fn textos_mixtos_no_fallan() {
    let mut te = TextEngine::new(&font());
    let s = style(13.0);
    for t in ["", " ", "文件夹", "تقرير.pdf", "📁 carpeta", "a\u{0301}e\u{0301}", "\u{200d}"] {
        let l = te.layout(t, &s, Some(60.0), 1.25);
        assert!(l.size.w >= 0.0 && l.size.w <= 60.5);
        let _ = l.index_for_x(5.0);
        let _ = l.x_for_index(t.len());
    }
}
