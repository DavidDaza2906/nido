//! Los iconos de archivos y carpetas dibujados como en la maqueta (`icon_style = "nido"`):
//! la carpeta con su pestaña, del color de `view.folder_color` (o neutra), y la hoja blanca con
//! la extensión en una etiqueta de color.

use crate::Cx;
use nido_core::entry::Entry;
use nido_core::geom::{Point, Rect};
use nido_px::{Align, Canvas, Color, Overflow, TextStyle, Weight};

/// El color de la carpeta `path`: el suyo propio (`ops.folder_color`), el que puso un plugin
/// con `view.folder_color` (`accent` o `#rrggbb`), el `folder` del tema, o uno neutro sacado
/// del texto secundario.
pub fn folder_color(cx: &Cx, path: &std::path::Path) -> Color {
    let k = &cx.theme.colors;
    if let Some(c) = cx.state.folder_color_of(path).and_then(Color::parse) {
        return c;
    }
    match cx.state.folder_color.as_deref() {
        Some("accent") => k.accent,
        Some(s) => Color::parse(s).unwrap_or(k.fg_dim),
        None => k.folder.unwrap_or(k.fg_dim),
    }
}

/// Una carpeta en el cuadrado `b`: pestaña atrás más oscura y frente más claro.
pub fn paint_folder(canvas: &mut Canvas, b: Rect, c: Color, opacity: f32, theme: &nido_theme::Theme) {
    let s = b.w;
    if let Some(img) = theme.effects.folder_image.as_deref().and_then(crate::core::effects::theme_image) {
        crate::core::effects::cover(canvas, &img, b, b.inset(-s), 0.0, opacity);
        return;
    }
    let a = |col: Color| col.with_alpha((col.a as f32 * opacity) as u8);
    let white = Color::rgba(255, 255, 255, 255);
    let black = Color::rgba(0, 0, 0, 255);
    let body = Rect::new(b.x + s * 0.03, b.y + s * 0.2, s * 0.94, s * 0.7);
    let r = (s * 0.08).max(1.5);
    // Fondo: la pestaña baja hasta adentro del cuerpo (sin unión visible) y el cuerpo es uno.
    let tab = Rect::new(body.x, body.y - s * 0.08, body.w * 0.4, s * 0.08 + r * 2.0);
    canvas.fill_rounded(tab, r * 0.7, a(c.mix(black, 0.2)));
    canvas.fill_rounded(body, r, a(c.mix(white, 0.1)));
    // Frente: mismo ancho que el fondo, con las cuatro esquinas redondeadas.
    let top = body.y + s * 0.1;
    let front_c = a(c.mix(white, 0.22));
    let front = Rect::new(body.x, top, body.w, body.bottom() - top);
    if theme.effects.gloss && s >= 24.0 {
        // Vidrio: el frente con degradado, el reflejo arriba y un borde de luz.
        let (hi, lo) = (a(c.mix(white, 0.45)), a(c.mix(black, 0.08)));
        crate::core::effects::vgradient(canvas, front, front, r, hi, lo);
        crate::core::effects::gloss_with(canvas, front, r, theme, 0.8 * opacity);
    } else {
        canvas.fill_rounded(front, r, front_c);
    }
}

/// El icono de archivo de la maqueta: una hoja blanca con la extensión en una etiqueta de
/// color abajo (el color sale de la extensión, siempre el mismo para la misma).
pub fn paint_page(canvas: &mut Canvas, ibox: Rect, e: &Entry, opacity: f32, cx: &mut Cx) {
    let s = ibox.w;
    let page = Rect::new(ibox.x + s * 0.22, ibox.y + s * 0.06, s * 0.56, s * 0.8);
    let a = |v: u8| (v as f32 * opacity) as u8;
    let themed = cx.theme.effects.page_image.as_deref().and_then(crate::core::effects::theme_image);
    if let Some(img) = &themed {
        crate::core::effects::cover(canvas, img, ibox, ibox.inset(-s), 0.0, opacity);
    }
    if themed.is_none() {
        canvas.fill_rounded(page.translate(0.0, 1.0), s * 0.06, Color::rgba(0, 0, 0, a(70)));
    }
    // Sobre un fondo claro la hoja blanca se perdería: lleva un borde del tema.
    let bg = cx.theme.colors.bg;
    if themed.is_none() && bg.r as u32 + bg.g as u32 + bg.b as u32 > 3 * 200 {
        let b = cx.theme.colors.border;
        canvas.fill_rounded(page.inset(-1.0), s * 0.06 + 1.0, b.with_alpha((b.a as f32 * opacity) as u8));
    }
    let sheet = cx.theme.colors.page.unwrap_or(Color::rgba(255, 255, 255, 255));
    let sheet = sheet.with_alpha(a(sheet.a));
    if themed.is_some() {
    } else if cx.theme.effects.gloss && s >= 24.0 {
        // Vidrio: la hoja de blanco a celeste, con reflejo.
        let (hi, lo) = (Color::rgba(255, 255, 255, a(255)), Color::rgba(222, 238, 250, a(255)));
        crate::core::effects::vgradient(canvas, page, page, s * 0.06, hi, lo);
        crate::core::effects::gloss_with(canvas, page, s * 0.06, cx.theme, 0.6 * opacity);
    } else {
        canvas.fill_rounded(page, s * 0.06, sheet);
    }
    let name = e.name.to_string_lossy();
    let ext: String = match name.rsplit_once('.') {
        Some((stem, x)) if !stem.is_empty() && !x.is_empty() => x.chars().take(4).collect::<String>().to_uppercase(),
        _ => return,
    };
    let c = badge_color(&ext);
    if s < 30.0 {
        // Chica (lista): solo una franja del color, sin letras.
        let band = Rect::new(page.x, page.bottom() - page.h * 0.3, page.w, page.h * 0.3);
        canvas.fill_rounded(band, s * 0.06, c.with_alpha(a(255)));
        return;
    }
    let mut st = TextStyle {
        family: "".into(),
        size: (s * 0.125).max(7.0),
        weight: Weight::BOLD,
        italic: false,
        align: Align::Center,
        overflow: Overflow::Clip,
        max_lines: 1,
    };
    st.size = st.size.min(page.w * 0.3);
    let bw = page.w - s * 0.1;
    let l = cx.text.layout(&ext, &st, Some(bw), canvas.scale());
    let badge = Rect::new(page.x + s * 0.05, page.bottom() - s * 0.1 - l.size.h, bw, l.size.h + 2.0);
    canvas.fill_rounded(badge, 2.0, c.with_alpha(a(255)));
    crate::core::effects::gloss_with(canvas, badge, 2.0, cx.theme, 0.5 * opacity);
    canvas.text(&l, Point::new(badge.x, badge.y + 1.0), Color::rgba(255, 255, 255, a(255)));
}

pub fn badge_color(ext: &str) -> Color {
    let rgb = match ext {
        "PDF" => 0xd9534f,
        "MD" | "TXT" | "LOG" => 0x5b6b7a,
        "XLS" | "XLSX" | "ODS" | "CSV" => 0x2e8b57,
        "DOC" | "DOCX" | "ODT" => 0x3b6fc4,
        "PPT" | "PPTX" | "ODP" => 0xd9773a,
        "RS" | "PY" | "JS" | "TS" | "C" | "H" | "GO" | "LUA" | "SH" => 0xc06a2b,
        "FLAC" | "MP3" | "OGG" | "WAV" | "OPUS" => 0x7b5cc4,
        "ZIP" | "TAR" | "GZ" | "XZ" | "7Z" | "ZST" | "RAR" => 0x8a6d3b,
        _ => {
            let h = ext.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
            [0x5b6b7a, 0x3b8f8a, 0x8a5ba6, 0xb0695a, 0x4f7fb0][(h % 5) as usize]
        }
    };
    Color::rgba((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255)
}
