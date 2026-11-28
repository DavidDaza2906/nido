//! Lienzo: formato de salida, daño, recortes, imágenes y los dos backends.

mod comun;

use comun::{TempDir, font, gradient, px, style};
use nido_core::geom::{Point, Rect};
use nido_px::{Backend, Canvas, Color, Filter, TextEngine};

const BACKENDS: [Backend; 2] = [Backend::Vello, Backend::TinySkia];

#[test]
fn formato_argb8888_premultiplicado() {
    for b in BACKENDS {
        let mut c = Canvas::new(b, 4, 4, 1.0);
        c.begin(&[]);
        c.fill_rect(Rect::new(0.0, 0.0, 4.0, 4.0), Color::rgba(255, 0, 0, 255));
        c.fill_rect(Rect::new(0.0, 0.0, 2.0, 2.0), Color::rgba(0, 0, 255, 128));
        let d = c.finish();
        assert_eq!(d, vec![(0, 0, 4, 4)]);
        // Rojo opaco: B=0, G=0, R=255, A=255 en memoria.
        assert_eq!(px(c.pixels(), 4, 3, 3), [0, 0, 255, 255], "{b:?}");
        // Azul al 50 % sobre rojo: sigue opaco, mezcla de R y B.
        let p = px(c.pixels(), 4, 0, 0);
        assert_eq!(p[3], 255, "{b:?}");
        assert!(p[0] > 100 && p[2] > 100, "{b:?}: {p:?}");
    }
}

#[test]
fn transparente_queda_premultiplicado() {
    for b in BACKENDS {
        let mut c = Canvas::new(b, 2, 2, 1.0);
        c.begin(&[]);
        c.fill_rect(Rect::new(0.0, 0.0, 2.0, 2.0), Color::rgba(255, 255, 255, 64));
        c.finish();
        let p = px(c.pixels(), 2, 1, 1);
        assert!((p[3] as i32 - 64).abs() <= 1, "{b:?}: {p:?}");
        assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3], "{b:?}: no premultiplicado {p:?}");
    }
}

#[test]
fn solo_redibuja_el_dano() {
    for b in BACKENDS {
        let mut c = Canvas::new(b, 100, 100, 1.0);
        c.begin(&[]);
        c.fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Color::rgba(0, 255, 0, 255));
        c.finish();
        // Segundo cuadro: se pinta todo de rojo pero solo está dañada una franja.
        c.begin(&[Rect::new(10.0, 20.0, 30.0, 10.0)]);
        c.fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Color::rgba(255, 0, 0, 255));
        let d = c.finish();
        assert_eq!(d, vec![(10, 20, 30, 10)], "{b:?}");
        assert_eq!(px(c.pixels(), 100, 15, 25), [0, 0, 255, 255], "{b:?}: dentro del daño");
        assert_eq!(px(c.pixels(), 100, 5, 5), [0, 255, 0, 255], "{b:?}: fuera del daño no se toca");
        assert_eq!(px(c.pixels(), 100, 15, 31), [0, 255, 0, 255], "{b:?}: justo debajo");
    }
}

#[test]
fn danos_superpuestos_se_juntan_y_escalan() {
    let mut c = Canvas::new(Backend::Vello, 200, 200, 2.0);
    assert_eq!(c.size().w, 100.0);
    c.begin(&[Rect::new(0.0, 0.0, 10.0, 10.0), Rect::new(5.0, 5.0, 10.0, 10.0), Rect::new(50.0, 50.0, 1.5, 1.5)]);
    let mut d = c.finish();
    d.sort();
    assert_eq!(d, vec![(0, 0, 30, 30), (100, 100, 3, 3)]);
    // Fuera del lienzo se recorta.
    c.begin(&[Rect::new(90.0, 90.0, 50.0, 50.0)]);
    assert_eq!(c.finish(), vec![(180, 180, 20, 20)]);
}

#[test]
fn recortes_anidados() {
    for b in BACKENDS {
        let mut c = Canvas::new(b, 60, 60, 1.0);
        c.begin(&[]);
        c.fill_rect(Rect::new(0.0, 0.0, 60.0, 60.0), Color::rgba(0, 0, 0, 255));
        c.clip_push(Rect::new(10.0, 10.0, 40.0, 40.0), 0.0);
        c.clip_push(Rect::new(0.0, 0.0, 30.0, 30.0), 0.0);
        c.fill_rect(Rect::new(0.0, 0.0, 60.0, 60.0), Color::rgba(255, 255, 255, 255));
        c.clip_pop();
        c.clip_pop();
        c.finish();
        assert_eq!(px(c.pixels(), 60, 20, 20), [255, 255, 255, 255], "{b:?}: dentro de los dos");
        assert_eq!(px(c.pixels(), 60, 5, 5), [0, 0, 0, 255], "{b:?}: fuera del primero");
        assert_eq!(px(c.pixels(), 60, 40, 40), [0, 0, 0, 255], "{b:?}: fuera del segundo");
    }
}

#[test]
fn imagenes_mismo_arc_mismo_handle_y_desalojo() {
    let mut c = Canvas::new(Backend::Vello, 64, 64, 1.0);
    let a = gradient(16, 16);
    let b = gradient(16, 16);
    let ha = c.upload(&a);
    assert_eq!(c.upload(&a), ha);
    let hb = c.upload(&b);
    assert_ne!(ha, hb);
    assert_eq!(c.images_len(), 2);
    for _ in 0..5 {
        c.begin(&[]);
        c.image(&ha, Rect::new(0.0, 0.0, 32.0, 32.0), Filter::Smooth, 1.0);
        c.finish();
    }
    c.evict_unused(2);
    assert_eq!(c.images_len(), 1, "b no se usó en 5 cuadros");
    assert_eq!(c.upload(&a), ha);
}

#[test]
fn imagen_conserva_la_proporcion() {
    for b in BACKENDS {
        let mut c = Canvas::new(b, 100, 100, 1.0);
        let img = gradient(40, 20);
        let h = c.upload(&img);
        c.begin(&[]);
        c.image(&h, Rect::new(0.0, 0.0, 100.0, 100.0), Filter::Smooth, 1.0);
        c.finish();
        // 40×20 en 100×100 → 100×50 centrado verticalmente: arriba y abajo vacíos.
        assert_eq!(px(c.pixels(), 100, 50, 10)[3], 0, "{b:?}: banda vacía arriba");
        assert_eq!(px(c.pixels(), 100, 2, 30)[3], 255, "{b:?}: imagen opaca en el borde");
        assert_eq!(px(c.pixels(), 100, 50, 90)[3], 0, "{b:?}: banda vacía abajo");
    }
}

#[test]
fn texto_y_sombra_dibujan_algo_en_los_dos_backends() {
    let mut te = TextEngine::new(&font());
    let l = te.layout("Hola nido", &style(20.0), None, 1.0);
    for b in BACKENDS {
        let mut c = Canvas::new(b, 200, 80, 1.0);
        c.begin(&[]);
        c.shadow(Rect::new(20.0, 20.0, 160.0, 40.0), 8.0, 12.0, Color::rgba(0, 0, 0, 200));
        c.text(&l, Point::new(30.0, 25.0), Color::rgba(255, 255, 255, 255));
        c.line(Point::new(0.0, 79.0), Point::new(200.0, 79.0), 1.0, Color::rgba(255, 0, 0, 255));
        c.finish();
        // Sombra: hay alfa por fuera del rectángulo (difusa).
        assert!(px(c.pixels(), 200, 100, 15)[3] > 0, "{b:?}: sombra difusa");
        // Texto: algún píxel claro dentro de la caja del texto.
        let mut lit = 0;
        for y in 25..(25 + l.size.h as u32) {
            for x in 30..(30 + l.size.w as u32) {
                if px(c.pixels(), 200, x, y)[2] > 200 {
                    lit += 1;
                }
            }
        }
        assert!(lit > 20, "{b:?}: el texto debería verse ({lit} píxeles claros)");
        assert_eq!(px(c.pixels(), 200, 100, 79), [0, 0, 255, 255], "{b:?}: línea nítida");
    }
}

#[test]
fn vello_y_tiny_skia_se_parecen() {
    let draw = |b: Backend| {
        let mut c = Canvas::new(b, 120, 80, 1.5);
        c.begin(&[]);
        c.fill_rect(Rect::new(0.0, 0.0, 80.0, 60.0), Color::rgba(20, 20, 24, 255));
        c.fill_rounded(Rect::new(5.0, 5.0, 50.0, 30.0), 8.0, Color::rgba(200, 180, 255, 255));
        c.stroke_rounded(Rect::new(10.0, 40.0, 60.0, 15.0), 4.0, 1.0, Color::rgba(255, 255, 255, 255));
        c.finish();
        c.pixels().to_vec()
    };
    let (a, b) = (draw(Backend::Vello), draw(Backend::TinySkia));
    let diff: u64 = a.iter().zip(&b).map(|(x, y)| (*x as i32 - *y as i32).unsigned_abs() as u64).sum();
    let mean = diff as f64 / a.len() as f64;
    assert!(mean < 2.0, "diferencia media por canal {mean:.2}");
}

#[test]
fn save_png_ida_y_vuelta() {
    let dir = TempDir::new("png");
    let mut c = Canvas::new(Backend::Vello, 8, 4, 1.0);
    c.begin(&[]);
    c.fill_rect(Rect::new(0.0, 0.0, 8.0, 4.0), Color::rgba(10, 20, 30, 255));
    c.fill_rect(Rect::new(0.0, 0.0, 4.0, 4.0), Color::rgba(0, 0, 0, 0));
    c.finish();
    let p = dir.path().join("x.png");
    c.save_png(&p).expect("guardar png");
    let img = image::open(&p).expect("leer png").to_rgba8();
    assert_eq!(img.dimensions(), (8, 4));
    assert_eq!(img.get_pixel(6, 2).0, [10, 20, 30, 255]);
    // Error de E/S como error, no pánico.
    assert!(c.save_png(&dir.path().join("no/existe/x.png")).is_err());
}

#[test]
fn lienzo_vacio_no_falla() {
    for b in BACKENDS {
        let mut c = Canvas::new(b, 0, 0, 1.0);
        c.begin(&[]);
        c.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::rgba(1, 2, 3, 255));
        assert!(c.finish().is_empty());
        c.resize(10, 10, f32::NAN);
        assert_eq!(c.scale(), 1.0);
        c.begin(&[Rect::new(-5.0, -5.0, 3.0, 3.0)]);
        assert!(c.finish().is_empty());
    }
}

#[test]
fn textos_rasterizados_se_reusan_y_se_sueltan() {
    let mut te = TextEngine::new(&font());
    let mut c = Canvas::new(Backend::Vello, 300, 100, 1.0);
    let a = te.layout("primero", &style(14.0), None, 1.0);
    let b = te.layout("segundo", &style(14.0), None, 1.0);
    for _ in 0..3 {
        c.begin(&[]);
        c.text(&a, Point::new(0.0, 0.0), Color::rgba(255, 255, 255, 255));
        c.text(&b, Point::new(0.0, 30.0), Color::rgba(255, 255, 255, 255));
        c.text(&b, Point::new(0.0, 60.0), Color::rgba(200, 0, 0, 255));
        c.finish();
    }
    // Uno por (layout, color): tres, aunque se dibujaron nueve veces.
    assert_eq!(c.text_cache_len(), 3);
    let antes = c.text_cache_bytes();
    assert!(antes > 0);
    // Si el layout deja de existir, su texto rasterizado se suelta en el próximo cuadro.
    drop(a);
    te.clear_cache();
    c.begin(&[]);
    c.text(&b, Point::new(0.0, 30.0), Color::rgba(255, 255, 255, 255));
    c.finish();
    assert_eq!(c.text_cache_len(), 2);
    // Con presupuesto cero se suelta todo lo que no se dibujó en el último cuadro.
    c.set_text_cache_budget(0);
    assert!(c.text_cache_len() <= 2);
    c.clear_text_cache();
    assert_eq!(c.text_cache_bytes(), 0);
}

#[test]
fn el_borde_va_por_dentro() {
    for b in BACKENDS {
        let mut c = Canvas::new(b, 40, 40, 1.0);
        c.begin(&[]);
        c.stroke_rounded(Rect::new(10.0, 10.0, 20.0, 20.0), 0.0, 2.0, Color::rgba(255, 255, 255, 255));
        c.finish();
        assert_eq!(px(c.pixels(), 40, 10, 20)[3], 255, "{b:?}: primera columna del borde");
        assert_eq!(px(c.pixels(), 40, 11, 20)[3], 255, "{b:?}: segunda columna del borde");
        assert_eq!(px(c.pixels(), 40, 9, 20)[3], 0, "{b:?}: nada por fuera");
        assert_eq!(px(c.pixels(), 40, 12, 20)[3], 0, "{b:?}: hueco por dentro");
        assert_eq!(px(c.pixels(), 40, 29, 20)[3], 255, "{b:?}: lado derecho por dentro");
        assert_eq!(px(c.pixels(), 40, 30, 20)[3], 0, "{b:?}: nada a la derecha");
    }
}
