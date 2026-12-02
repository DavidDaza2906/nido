//! Los `[effects]` del tema: brillo de vidrio, degradados e imagen de fondo de la ventana.

use nido_core::geom::Rect;
use nido_core::image::SharedImage;
use nido_px::{Canvas, Color, Filter};
use nido_theme::Theme;
use std::cell::RefCell;

/// El reflejo de vidrio (Frutiger Aero) sobre `r`: la mitad de arriba con una luz blanca que se
/// apaga hacia el medio y un borde de luz. No hace nada si el tema no tiene `gloss`.
pub(crate) fn gloss(canvas: &mut Canvas, r: Rect, radius: f32, t: &Theme) {
    gloss_with(canvas, r, radius, t, 1.0);
}

/// Como [`gloss`], con la luz multiplicada por `k` (más suave detrás de un texto blanco).
pub(crate) fn gloss_with(canvas: &mut Canvas, r: Rect, radius: f32, t: &Theme, k: f32) {
    if !t.effects.gloss || r.h < 6.0 || r.w < 6.0 {
        return;
    }
    canvas.clip_push(r, radius);
    let half = (r.h * 0.5).round();
    let mut y = 0.0;
    while y < half {
        let f = y / half;
        let a = ((150.0 * (1.0 - f) + 55.0 * f) * k).round() as u8;
        canvas.fill_rect(Rect::new(r.x, r.y + y, r.w, 1.0), Color::rgba(255, 255, 255, a));
        y += 1.0;
    }
    // Abajo, un poco de luz que rebota.
    let mut y = r.h * 0.75;
    while y < r.h {
        let f = (y - r.h * 0.75) / (r.h * 0.25);
        canvas.fill_rect(Rect::new(r.x, r.y + y, r.w, 1.0), Color::rgba(255, 255, 255, (40.0 * f * k) as u8));
        y += 1.0;
    }
    canvas.clip_pop();
    canvas.stroke_rounded(
        r.inset(0.5),
        (radius - 0.5).max(0.0),
        1.0,
        Color::rgba(255, 255, 255, (170.0 * k.max(0.6)) as u8),
    );
}

/// Un degradado vertical de `top` a `bottom` sobre `r`, recortado a `clip` con `radius`.
pub(crate) fn vgradient(canvas: &mut Canvas, r: Rect, clip: Rect, radius: f32, top: Color, bottom: Color) {
    canvas.clip_push(clip, radius);
    let step: f32 = 2.0;
    let mut y = 0.0;
    while y < r.h {
        let c = top.mix(bottom, (y / r.h.max(1.0)).clamp(0.0, 1.0));
        canvas.fill_rect(Rect::new(r.x, r.y + y, r.w, step.min(r.h - y)), c);
        y += step;
    }
    canvas.clip_pop();
}

thread_local! {
    /// La imagen de fondo ya leída: (ruta, imagen). Se vuelve a leer si cambia la ruta.
    static BACKDROP: RefCell<Option<(String, Option<SharedImage>)>> = const { RefCell::new(None) };
}

fn backdrop_image(path: &str) -> Option<SharedImage> {
    BACKDROP.with(|b| {
        let mut b = b.borrow_mut();
        if b.as_ref().is_none_or(|(p, _)| p != path) {
            // Si no se puede leer, la ventana queda con sus colores, sin imagen.
            let img = nido_px::load_image(std::path::Path::new(path), 2560);
            *b = Some((path.to_owned(), img));
        }
        b.as_ref().and_then(|(_, i)| i.clone())
    })
}

/// La imagen de fondo del tema cubriendo `bounds` (recortada a `clip`), centrada.
pub(crate) fn backdrop(canvas: &mut Canvas, bounds: Rect, clip: Rect, t: &Theme) {
    let Some(path) = t.effects.background_image.as_deref() else { return };
    let Some(img) = backdrop_image(path) else { return };
    let (iw, ih) = (img.width as f32, img.height as f32);
    let s = (bounds.w / iw).max(bounds.h / ih);
    let (w, h) = (iw * s, ih * s);
    let dst = Rect::new(bounds.x + (bounds.w - w) / 2.0, bounds.y + (bounds.h - h) / 2.0, w, h);
    let hd = canvas.upload(&img);
    canvas.clip_push(clip, 0.0);
    canvas.image(&hd, dst, Filter::Smooth, 1.0);
    canvas.clip_pop();
}

thread_local! {
    /// Las cuatro esquinas del ornamento ya leídas y reflejadas: (ruta, [↖, ↗, ↙, ↘]).
    static CORNERS: RefCell<Option<(String, Option<[SharedImage; 4]>)>> = const { RefCell::new(None) };
}

fn corner_images(path: &str) -> Option<[SharedImage; 4]> {
    CORNERS.with(|c| {
        let mut c = c.borrow_mut();
        if c.as_ref().is_none_or(|(p, _)| p != path) {
            let imgs = nido_px::load_image(std::path::Path::new(path), 1024).map(|tl| {
                [
                    nido_px::flip_image(&tl, true, false),
                    nido_px::flip_image(&tl, false, true),
                    nido_px::flip_image(&tl, true, true),
                ]
                .into_iter()
                .fold(vec![tl.clone()], |mut v, i| {
                    v.push(i);
                    v
                })
            });
            let imgs = imgs.and_then(|v| <[SharedImage; 4]>::try_from(v).ok());
            *c = Some((path.to_owned(), imgs));
        }
        c.as_ref().and_then(|(_, i)| i.clone())
    })
}

/// El marco ornamental de una tarjeta (`effects.frame`): un bisel de oro de siete tonos (sombra,
/// oro, luz, brillo, oro, sombra y un filete fino por dentro). En las esquinas, el ornamento de
/// `frame_corner` si hay; si no, un rombo con su gema (`frame_gem`).
pub(crate) fn frame(canvas: &mut Canvas, b: Rect, radius: f32, t: &Theme) {
    let Some(c) = t.effects.frame else { return };
    if b.w < 40.0 || b.h < 40.0 {
        return;
    }
    let black = Color::rgba(0, 0, 0, 255);
    let shine = Color::rgba(255, 246, 214, 255);
    let tone = |k: f32| if k < 0.0 { c.mix(black, -k) } else { c.mix(shine, k) }.with_alpha(c.a);
    // De afuera hacia adentro: el perfil de una moldura de oro.
    for (i, k) in [-0.7, -0.25, 0.15, 0.55, 0.85, 0.35, -0.1, -0.55, -0.8].into_iter().enumerate() {
        let d = i as f32 + 0.5;
        canvas.stroke_rounded(b.inset(d), (radius - i as f32).max(0.0), 1.0, tone(k));
    }
    // Un filete fino más adentro, separado por una línea de sombra.
    let inner = b.inset(12.5);
    canvas.stroke_rounded(inner.inset(-1.0), 0.0, 1.0, Color::rgba(0, 0, 0, 120));
    canvas.stroke_rounded(inner, 0.0, 1.0, tone(0.2).with_alpha((c.a as u32 * 150 / 255) as u8));
    if let Some(path) = t.effects.frame_corner.as_deref()
        && let Some(imgs) = corner_images(path)
    {
        let s = t.effects.frame_corner_size.unwrap_or(48.0);
        let at = [(b.x, b.y), (b.right() - s, b.y), (b.x, b.bottom() - s), (b.right() - s, b.bottom() - s)];
        for (img, (x, y)) in imgs.iter().zip(at) {
            let h = canvas.upload(img);
            canvas.image(
                &h,
                Rect::new(x - 4.0, y - 4.0, s, s)
                    .translate(if x > b.x { 8.0 } else { 0.0 }, if y > b.y { 8.0 } else { 0.0 }),
                Filter::Smooth,
                1.0,
            );
        }
        return;
    }
    let (light, dark) = (tone(0.5), tone(-0.6));
    let corners = [
        (b.x + 2.5, b.y + 2.5),
        (b.right() - 2.5, b.y + 2.5),
        (b.x + 2.5, b.bottom() - 2.5),
        (b.right() - 2.5, b.bottom() - 2.5),
    ];
    for (x, y) in corners {
        let s: f32 = 9.0;
        let mut dy = -s;
        while dy <= s {
            let w = s - dy.abs();
            let col = if dy < 0.0 { light } else { c };
            canvas.fill_rect(Rect::new(x - w, y + dy, w * 2.0, 1.0), col);
            dy += 1.0;
        }
        if let Some(g) = t.effects.frame_gem {
            let gem = Rect::new(x - 4.0, y - 4.0, 8.0, 8.0);
            canvas.fill_rounded(gem.inset(-1.0), 5.0, dark);
            canvas.fill_rounded(gem, 4.0, g);
            canvas.fill_rounded(Rect::new(x - 2.5, y - 3.0, 3.0, 2.5), 1.25, Color::rgba(255, 255, 255, 190));
        }
    }
}

/// Una ranura de inventario (`effects.slots`) detrás del icono `r`: hundida, con borde de
/// latón; la elegida con el borde y un halo del acento.
pub(crate) fn slot(canvas: &mut Canvas, r: Rect, selected: bool, t: &Theme) {
    if !t.effects.slots {
        return;
    }
    let k = &t.colors;
    let rad = t.metrics.radius_small + 2.0;
    if selected {
        for (i, a) in [(4.0, 40u8), (2.5, 70), (1.0, 110)] {
            canvas.fill_rounded(r.inset(-i), rad + i, k.accent.with_alpha(a));
        }
    }
    vgradient(canvas, r, r, rad, Color::rgba(0, 0, 0, 200), Color::rgba(25, 18, 12, 170));
    // Sombra adentro, arriba: se ve hundida.
    canvas.clip_push(r, rad);
    for i in 0..4 {
        canvas.fill_rect(Rect::new(r.x, r.y + i as f32, r.w, 1.0), Color::rgba(0, 0, 0, 90 - i * 20));
    }
    canvas.clip_pop();
    let edge = if selected { k.accent } else { k.border };
    canvas.stroke_rounded(r.inset(0.5), rad, if selected { 2.0 } else { 1.0 }, edge);
    canvas.stroke_rounded(r.inset(1.5), (rad - 1.0).max(0.0), 1.0, Color::rgba(255, 230, 170, 28));
}

thread_local! {
    /// Imágenes del tema ya leídas, por ruta (`None`: no se pudo leer; no se reintenta).
    static IMAGES: RefCell<std::collections::HashMap<String, Option<SharedImage>>> = RefCell::new(Default::default());
}

/// Una imagen del tema (carpeta, hoja, texturas), leída una vez.
pub(crate) fn theme_image(path: &str) -> Option<SharedImage> {
    IMAGES.with(|m| {
        m.borrow_mut()
            .entry(path.to_owned())
            .or_insert_with(|| nido_px::load_image(std::path::Path::new(path), 2048))
            .clone()
    })
}

/// `img` cubriendo `bounds` (centrada, recortada a `clip` con radio `radius`).
pub(crate) fn cover(canvas: &mut Canvas, img: &SharedImage, bounds: Rect, clip: Rect, radius: f32, opacity: f32) {
    let (iw, ih) = (img.width as f32, img.height as f32);
    let s = (bounds.w / iw).max(bounds.h / ih);
    let (w, h) = (iw * s, ih * s);
    let dst = Rect::new(bounds.x + (bounds.w - w) / 2.0, bounds.y + (bounds.h - h) / 2.0, w, h);
    let hd = canvas.upload(img);
    canvas.clip_push(clip, radius);
    canvas.image(&hd, dst, Filter::Smooth, opacity);
    canvas.clip_pop();
}

/// La textura del tema para `Toolbar` o `Sidebar`, si hay. Devuelve si pintó.
pub(crate) fn texture(canvas: &mut Canvas, toolbar: bool, bounds: Rect, clip: Rect, radius: f32, t: &Theme) -> bool {
    let p = if toolbar { t.effects.toolbar_image.as_deref() } else { t.effects.sidebar_image.as_deref() };
    let Some(img) = p.and_then(theme_image) else { return false };
    cover(canvas, &img, bounds, clip, radius, 1.0);
    true
}

/// Cómo va un control con marco ornamental.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ornate {
    /// Una placa en relieve: botones.
    Plate,
    /// Hundido en la madera: campos (búsqueda, ruta) y el fondo de los selectores.
    Well,
    /// Encendido: la opción elegida o el botón apretado.
    Lit,
}

/// Un control como los de un juego de fantasía (con `effects.frame`): placa de metal oscuro o
/// pozo hundido, borde de oro biselado con brillo arriba y sombra abajo, y remaches en los
/// extremos. Devuelve `false` (sin pintar nada) si el tema no tiene marco.
pub(crate) fn ornate(canvas: &mut Canvas, r: Rect, radius: f32, kind: Ornate, t: &Theme) -> bool {
    let Some(c) = t.effects.frame else { return false };
    let black = Color::rgba(0, 0, 0, 255);
    let shine = Color::rgba(255, 246, 214, 255);
    let tone = |k: f32| if k < 0.0 { c.mix(black, -k) } else { c.mix(shine, k) }.with_alpha(255);
    let rad = radius.min(r.h / 2.0);
    // Sombra bajo la placa (las hundidas no la llevan).
    if kind != Ornate::Well {
        canvas.fill_rounded(r.translate(0.0, 1.5), rad, Color::rgba(0, 0, 0, 150));
    }
    // El borde de oro: un degradado de luz arriba a sombra abajo, en dos anillos.
    let (top, bot) = if kind == Ornate::Well { (tone(-0.55), tone(0.25)) } else { (tone(0.45), tone(-0.5)) };
    vgradient(canvas, r, r, rad, top, bot);
    let inner = r.inset(1.0);
    vgradient(canvas, inner, inner, (rad - 1.0).max(0.0), tone(-0.65), tone(-0.75));
    let face = r.inset(2.0);
    let fr = (rad - 2.0).max(0.0);
    // Las caras salen del tema: la placa de `surface_alt`, el pozo de `bg` y lo encendido de
    // `selection`, cada una con luz arriba y sombra abajo.
    let k = &t.colors;
    let solid = |c: Color| c.with_alpha(255);
    let (a, b) = match kind {
        Ornate::Plate => (solid(k.surface_alt).mix(shine, 0.12), solid(k.surface_alt).mix(black, 0.45)),
        Ornate::Well => (solid(k.bg).mix(black, 0.6).with_alpha(235), solid(k.bg).mix(shine, 0.04).with_alpha(235)),
        Ornate::Lit => (solid(k.selection).mix(shine, 0.2), solid(k.selection).mix(black, 0.5)),
    };
    vgradient(canvas, face, face, fr, a, b);
    canvas.clip_push(face, fr);
    match kind {
        // Brillo de metal en la mitad de arriba.
        Ornate::Plate | Ornate::Lit => {
            let hi = Rect::new(face.x, face.y, face.w, face.h * 0.45);
            vgradient(
                canvas,
                hi,
                hi,
                0.0,
                Color::rgba(255, 230, 180, if kind == Ornate::Lit { 60 } else { 34 }),
                Color::rgba(255, 230, 180, 0),
            );
        }
        // Sombra interior arriba: se ve hundido.
        Ornate::Well => {
            for i in 0..3 {
                canvas.fill_rect(Rect::new(face.x, face.y + i as f32, face.w, 1.0), Color::rgba(0, 0, 0, 120 - i * 35));
            }
        }
    }
    canvas.clip_pop();
    // Un hilo de luz justo bajo el borde de arriba.
    if kind != Ornate::Well {
        canvas.fill_rect(
            Rect::new(face.x + fr, face.y, (face.w - 2.0 * fr).max(0.0), 1.0),
            Color::rgba(255, 236, 190, 70),
        );
    }
    // Remaches de oro en los extremos de los controles anchos.
    if r.w > r.h * 2.2 && kind != Ornate::Well {
        for x in [r.x + r.h * 0.38, r.right() - r.h * 0.38] {
            let d = Rect::new(x - 2.0, r.y + r.h / 2.0 - 2.0, 4.0, 4.0);
            canvas.fill_rounded(d.translate(0.0, 0.8), 2.0, Color::rgba(0, 0, 0, 160));
            vgradient(canvas, d, d, 2.0, tone(0.6), tone(-0.3));
        }
    }
    true
}

/// Un filete de oro biselado fino (tres tonos) para menús, diálogos y la barra de disco, con
/// `effects.frame`. Devuelve `false` sin marco.
pub(crate) fn gilt_edge(canvas: &mut Canvas, r: Rect, radius: f32, t: &Theme) -> bool {
    let Some(c) = t.effects.frame else { return false };
    let black = Color::rgba(0, 0, 0, 255);
    let shine = Color::rgba(255, 246, 214, 255);
    canvas.stroke_rounded(r.inset(0.5), radius, 1.0, c.mix(black, 0.55).with_alpha(255));
    canvas.stroke_rounded(r.inset(1.5), (radius - 1.0).max(0.0), 1.0, c.mix(shine, 0.35).with_alpha(255));
    canvas.stroke_rounded(r.inset(2.5), (radius - 2.0).max(0.0), 1.0, c.mix(black, 0.2).with_alpha(255));
    canvas.stroke_rounded(r.inset(3.5), (radius - 3.0).max(0.0), 1.0, Color::rgba(0, 0, 0, 140));
    true
}

/// Un medallón para el icono de un lugar (`effects.frame`): disco oscuro con aro de oro.
pub(crate) fn medallion(canvas: &mut Canvas, r: Rect, t: &Theme) -> bool {
    let Some(c) = t.effects.frame else { return false };
    let black = Color::rgba(0, 0, 0, 255);
    let shine = Color::rgba(255, 246, 214, 255);
    let rad = r.w / 2.0;
    canvas.fill_rounded(r.translate(0.0, 1.0), rad, Color::rgba(0, 0, 0, 150));
    vgradient(canvas, r, r, rad, c.mix(shine, 0.45).with_alpha(255), c.mix(black, 0.55).with_alpha(255));
    let face = r.inset(1.5);
    let bg = t.colors.surface_alt.with_alpha(255);
    vgradient(canvas, face, face, face.w / 2.0, bg.mix(black, 0.55), bg.mix(shine, 0.08));
    true
}

/// La barra de desplazamiento como una varilla de oro (`effects.frame`).
pub(crate) fn gilt_bar(canvas: &mut Canvas, r: Rect, t: &Theme) -> bool {
    let Some(c) = t.effects.frame else { return false };
    let black = Color::rgba(0, 0, 0, 255);
    let shine = Color::rgba(255, 246, 214, 255);
    let rad = r.w / 2.0;
    canvas.fill_rounded(r.inset(-1.0), rad + 1.0, Color::rgba(0, 0, 0, 150));
    canvas.fill_rounded(r, rad, c.mix(black, 0.35).with_alpha(255));
    let hi = Rect::new(r.x + 1.0, r.y + 1.0, (r.w * 0.45).max(1.0), r.h - 2.0);
    canvas.fill_rounded(hi, rad, c.mix(shine, 0.4).with_alpha(255));
    true
}
