//! `Canvas::photo`: una imagen girada con marco blanco (las fotos apiladas de las carpetas).

use nido_core::geom::{Point, Rect, Size};
use nido_core::image::Rgba;
use nido_px::{Backend, Canvas, Color};
use std::sync::Arc;

/// Píxel ARGB premultiplicado (little-endian) → (r, g, b).
fn px(c: &Canvas, x: u32, y: u32) -> (u8, u8, u8) {
    let w = (c.size().w * c.scale()) as u32;
    let i = ((y * w + x) * 4) as usize;
    let p = &c.pixels()[i..i + 4];
    (p[2], p[1], p[0])
}

fn red(p: (u8, u8, u8)) -> bool {
    p.0 > 200 && p.1 < 60 && p.2 < 60
}

fn white(p: (u8, u8, u8)) -> bool {
    p.0 > 230 && p.1 > 230 && p.2 > 230
}

fn draw(backend: Backend, degrees: f32) -> Canvas {
    // Una foto roja apaisada de 40×20 en un fondo azul.
    let img = Arc::new(Rgba::new(40, 20, [220u8, 20, 20, 255].repeat(40 * 20)).unwrap());
    let mut c = Canvas::new(backend, 100, 100, 1.0);
    c.begin(&[]);
    c.fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Color::rgba(20, 40, 160, 255));
    let h = c.upload(&img);
    c.photo(&h, Point::new(50.0, 50.0), Size::new(40.0, 40.0), degrees, 3.0, 1.0);
    c.finish();
    c
}

#[test]
fn foto_derecha_y_girada_en_los_dos_motores() {
    for backend in [Backend::Vello, Backend::TinySkia] {
        let c = draw(backend, 0.0);
        // Ajustada sin deformar: 40×20 en el centro, marco blanco alrededor.
        assert!(red(px(&c, 50, 50)), "{backend:?} centro {:?}", px(&c, 50, 50));
        assert!(red(px(&c, 32, 50)), "{backend:?}");
        assert!(white(px(&c, 50, 38)), "{backend:?} marco arriba {:?}", px(&c, 50, 38));
        assert!(!red(px(&c, 50, 30)), "{backend:?} afuera");
        // Girada 90°: queda parada (20 de ancho, 40 de alto).
        let c = draw(backend, 90.0);
        assert!(red(px(&c, 50, 32)), "{backend:?} girada, arriba {:?}", px(&c, 50, 32));
        assert!(!red(px(&c, 32, 50)), "{backend:?} girada, a la izquierda ya no hay foto");
        // Un ángulo cualquiera no rompe nada y sigue roja en el centro.
        let c = draw(backend, -12.0);
        assert!(red(px(&c, 50, 50)));
    }
}
