//! Ayudas compartidas por los tests de nido-px.
#![allow(dead_code)]

use nido_core::image::{Rgba, SharedImage};
use nido_px::{Align, Overflow, TextStyle, Weight};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// Carpeta temporal propia; se borra al soltarla. Solo toca lo que ella misma creó.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> TempDir {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("nido-px-{tag}-{}-{n}", std::process::id()));
        if p.exists() {
            let _ = std::fs::remove_dir_all(&p);
        }
        std::fs::create_dir_all(&p).expect("crear carpeta temporal");
        TempDir(p)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Solo lo nuestro: siempre está bajo temp_dir y con el prefijo nido-px-.
        if self.0.starts_with(std::env::temp_dir())
            && self.0.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("nido-px-"))
        {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

pub fn style(size: f32) -> TextStyle {
    TextStyle {
        family: Arc::from(""),
        size,
        weight: Weight::REGULAR,
        italic: false,
        align: Align::Start,
        overflow: Overflow::EllipsisEnd,
        max_lines: 1,
    }
}

pub fn font() -> nido_theme::Font {
    nido_theme::Theme::default().font
}

/// Una imagen de prueba: degradé con un círculo transparente en el medio.
pub fn gradient(w: u32, h: u32) -> SharedImage {
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 - w as f32 / 2.0;
            let dy = y as f32 - h as f32 / 2.0;
            let inside = (dx * dx + dy * dy).sqrt() < w.min(h) as f32 / 5.0;
            data.extend_from_slice(&[
                (x * 255 / w.max(1)) as u8,
                (y * 255 / h.max(1)) as u8,
                200,
                if inside { 0 } else { 255 },
            ]);
        }
    }
    Arc::new(Rgba::new(w, h, data).expect("tamaño correcto"))
}

/// Píxel `(x, y)` del lienzo como `[b, g, r, a]`.
pub fn px(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * width + x) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
}

/// Carpeta de las capturas de la ola 1.
pub fn shots_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/shots/ola-1")
}
