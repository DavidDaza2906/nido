//! Modo diferido (W4-3): el lienzo no guarda píxeles y rasteriza directo en un buffer prestado
//! (el shm de `nido-wl`). Tiene que dar **los mismos píxeles** que el modo normal, cuadro a
//! cuadro y con daño parcial, y las texturas de imágenes muertas no se acumulan.

mod comun;

use comun::{font, gradient, style};
use nido_core::geom::{Point, Rect};
use nido_px::{Backend, Canvas, Color, Filter, TEXTURE_BUDGET, TextEngine};

/// Dibuja el cuadro `n` (cambia según `n` para que el daño importe).
fn frame(c: &mut Canvas, te: &mut TextEngine, n: u32, damage: &[Rect], img: &nido_core::image::SharedImage) {
    c.begin(damage);
    let sz = c.size();
    c.fill_rect(Rect::new(0.0, 0.0, sz.w, sz.h), Color::rgba(30, 30, 40, 255));
    for i in 0..40u32 {
        let y = i as f32 * 18.0;
        let c1 = Color::rgba((i * 7 + n * 13) as u8, (i * 3) as u8, (200 - i) as u8, 255);
        c.fill_rounded(Rect::new(4.0 + (n % 5) as f32, y, sz.w * 0.6, 16.0), 4.0, c1);
        let t = te.layout(&format!("fila {i} cuadro {n}"), &style(12.0), Some(300.0), c.scale());
        c.text(&t, Point::new(20.0, y + 1.0), Color::rgba(240, 240, 240, 255));
    }
    let h = c.upload(img);
    c.image(&h, Rect::new(sz.w - 120.0, 40.0, 100.0, 100.0), Filter::Smooth, 1.0);
    c.shadow(Rect::new(300.0, 300.0, 200.0, 120.0), 8.0, 12.0, Color::rgba(0, 0, 0, 120));
    c.finish();
}

#[test]
fn diferido_da_los_mismos_pixeles_que_el_normal() {
    let (w, h) = (700u32, 520u32);
    let mut te = TextEngine::new(&font());
    let img = gradient(64, 64);
    let mut normal = Canvas::new(Backend::Vello, w, h, 1.0);
    let mut dif = Canvas::new(Backend::Vello, w, h, 1.0);
    dif.set_deferred(true);
    assert!(dif.pixels().is_empty(), "sin copia propia del cuadro");
    // El "buffer de la plataforma": arranca con basura, el primer cuadro lo pisa entero.
    let mut shm = vec![0xA5u8; (w * h * 4) as usize];
    let danos: [&[Rect]; 5] = [
        &[],
        // Todo el ancho y una región parcial (compone sobre transparente sin tocar los costados).
        &[Rect::new(0.0, 100.0, w as f32, 60.0), Rect::new(50.0, 300.0, 200.0, 80.0)],
        // Región parcial grande.
        &[Rect::new(10.0, 0.0, 650.0, 500.0)],
        &[Rect::new(0.0, 0.0, w as f32, h as f32)],
        &[Rect::new(600.0, 10.0, 90.0, 30.0)],
    ];
    for (n, d) in danos.iter().enumerate() {
        frame(&mut normal, &mut te, n as u32, d, &img);
        frame(&mut dif, &mut te, n as u32, d, &img);
        assert!(dif.has_pending());
        let got = dif.render_into(&mut shm).expect("mismo tamaño");
        assert!(!got.is_empty());
        assert!(!dif.has_pending());
        assert!(shm == normal.pixels(), "cuadro {n}: el buffer prestado difiere del lienzo normal");
    }
    // Tamaño equivocado: no se pinta y el cuadro se conserva.
    frame(&mut dif, &mut te, 9, &[], &img);
    assert!(dif.render_into(&mut [0; 16]).is_none());
    assert!(dif.has_pending());
    // Dos cuadros seguidos sin buffer se rasterizan en orden.
    frame(&mut dif, &mut te, 10, &[Rect::new(0.0, 0.0, 50.0, 50.0)], &img);
    frame(&mut normal, &mut te, 9, &[], &img);
    frame(&mut normal, &mut te, 10, &[Rect::new(0.0, 0.0, 50.0, 50.0)], &img);
    let d = dif.render_into(&mut shm).expect("mismo tamaño");
    assert_eq!(d.len(), 2, "el daño de los dos cuadros: {d:?}");
    assert!(shm == normal.pixels());
    // `resize` y `discard_pending` olvidan lo anotado.
    frame(&mut dif, &mut te, 11, &[], &img);
    dif.discard_pending();
    assert!(!dif.has_pending());
    dif.resize(w, h + 1, 1.0);
    assert!(dif.pixels().is_empty() && !dif.has_pending());
    // Volver al modo normal vuelve a reservar memoria propia.
    dif.set_deferred(false);
    assert_eq!(dif.pixels().len(), (w * (h + 1) * 4) as usize);
}

#[test]
fn texturas_de_imagenes_muertas_se_sueltan() {
    let mut c = Canvas::new(Backend::Vello, 64, 64, 1.0);
    // 300 miniaturas distintas que se dibujan una vez y se sueltan (como al navegar).
    for _ in 0..300 {
        let img = gradient(32, 32);
        let h = c.upload(&img);
        c.begin(&[]);
        c.image(&h, Rect::new(0.0, 0.0, 32.0, 32.0), Filter::Smooth, 1.0);
        c.finish();
        drop(img);
    }
    c.begin(&[]);
    c.finish();
    assert_eq!(c.images_len(), 0, "ninguna imagen viva: ninguna textura");
    assert_eq!(c.texture_bytes(), 0);
    // Imágenes vivas: tope de bytes, lo dibujado en este cuadro no sale.
    let vivas: Vec<_> = (0..40).map(|_| gradient(256, 256)).collect();
    for img in &vivas {
        let h = c.upload(img);
        c.begin(&[]);
        c.image(&h, Rect::new(0.0, 0.0, 32.0, 32.0), Filter::Smooth, 1.0);
        c.finish();
    }
    assert!(c.texture_bytes() <= TEXTURE_BUDGET, "{} > {TEXTURE_BUDGET}", c.texture_bytes());
    // Se suelta solo lo necesario (las más viejas), no todo lo que no se dibujó en el cuadro.
    assert!(c.texture_bytes() > TEXTURE_BUDGET / 2, "se soltó de más: {}", c.texture_bytes());
    let ultima = c.upload(vivas.last().expect("hay"));
    let again = c.upload(vivas.last().expect("hay"));
    assert_eq!(ultima, again, "la última sigue subida");
}

#[test]
fn una_region_parcial_da_los_mismos_pixeles_que_la_entera() {
    // Una región que no ocupa todo el ancho se compone sobre transparente con `offset`; tiene
    // que dar lo mismo que la de todo el ancho (salvo el antialias según el origen de la
    // región, a lo sumo 1/255, como antes de W4-3).
    let (w, h) = (700u32, 520u32);
    let mut te = TextEngine::new(&font());
    let img = gradient(64, 64);
    let mut entera = Canvas::new(Backend::Vello, w, h, 1.0);
    let mut franjas = Canvas::new(Backend::Vello, w, h, 1.0);
    frame(&mut entera, &mut te, 0, &[], &img);
    frame(&mut franjas, &mut te, 0, &[], &img);
    frame(&mut entera, &mut te, 3, &[], &img);
    frame(&mut franjas, &mut te, 3, &[Rect::new(1.0, 0.0, w as f32 - 1.0, h as f32)], &img);
    let (a, b) = (entera.pixels(), franjas.pixels());
    let mut peor = (0u8, 0usize, 0usize);
    for y in 0..h as usize {
        for x in 1..w as usize {
            let i = (y * w as usize + x) * 4;
            for k in 0..4 {
                let d = a[i + k].abs_diff(b[i + k]);
                if d > peor.0 {
                    peor = (d, x, y);
                }
            }
        }
    }
    eprintln!("peor diferencia {peor:?}");
    assert!(peor.0 <= 1, "{peor:?}");
}

#[test]
fn una_region_parcial_no_toca_lo_de_afuera() {
    let (w, h) = (300u32, 200u32);
    let mut te = TextEngine::new(&font());
    let img = gradient(64, 64);
    let mut c = Canvas::new(Backend::Vello, w, h, 1.0);
    frame(&mut c, &mut te, 0, &[], &img);
    let antes = c.pixels().to_vec();
    frame(&mut c, &mut te, 3, &[Rect::new(40.0, 30.0, 100.0, 50.0)], &img);
    let despues = c.pixels();
    let mut cambiaron = 0;
    for y in 0..h as usize {
        for x in 0..w as usize {
            let i = (y * w as usize + x) * 4;
            let dentro = (40..140).contains(&x) && (30..80).contains(&y);
            if !dentro {
                assert_eq!(antes[i..i + 4], despues[i..i + 4], "({x}, {y}) fuera de la región cambió");
            } else if antes[i..i + 4] != despues[i..i + 4] {
                cambiaron += 1;
            }
        }
    }
    assert!(cambiaron > 0, "la región se repintó");
}
