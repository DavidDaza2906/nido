//! # nido-px
//!
//! Lienzo de dibujo por software, texto e iconos. Es el **único** crate que importa
//! `vello_cpu`, `tiny-skia`, `parley` y `fontique`; el resto de nido solo ve esta API.
//!
//! - Coordenadas **lógicas** ([`nido_core::geom`]). El lienzo multiplica por `scale` y redondea
//!   a píxeles físicos.
//! - El buffer de salida es ARGB8888 premultiplicado en little-endian (el `wl_shm` `Argb8888`
//!   de Wayland), listo para copiar a la superficie.
//! - Daño: [`Canvas::begin`] recibe las regiones sucias; todo lo que se dibuja fuera se
//!   descarta, y [`Canvas::finish`] devuelve lo que hay que reportar con `wl_surface.damage`.
//! - Texto: [`TextEngine::layout`] da forma una vez y devuelve un [`TextLayout`] que se guarda
//!   en caché; dibujarlo después no vuelve a dar forma (PLAN.md §2.1).
//!
//! **Contrato congelado (ola 0).** W1-6 implementa el cuerpo de cada función; las firmas no
//! cambian sin RFC.

use nido_core::geom::{Point, Rect, Size};
use nido_core::image::SharedImage;
pub use nido_theme::Color;
use std::sync::Arc;

/// Qué backend dibuja. `Vello` es el normal; `TinySkia` queda de reserva (PLAN.md §2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backend {
    #[default]
    Vello,
    TinySkia,
}

/// Peso de la fuente (100…900).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Weight(pub u16);

impl Weight {
    pub const REGULAR: Weight = Weight(400);
    pub const MEDIUM: Weight = Weight(500);
    pub const BOLD: Weight = Weight(700);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

/// Cómo cortar lo que no entra.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Overflow {
    /// `nombre-muy-lar…`
    #[default]
    EllipsisEnd,
    /// `nombre-m….pdf`: conserva la extensión (para nombres de archivo).
    EllipsisMiddle,
    /// Partir en líneas (la cuadrícula usa hasta `max_lines`).
    Wrap,
    Clip,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// Familia de fontconfig; vacío = la del tema.
    pub family: Arc<str>,
    pub size: f32,
    pub weight: Weight,
    pub italic: bool,
    pub align: Align,
    pub overflow: Overflow,
    pub max_lines: u8,
}

/// Un texto con forma ya calculada. Barato de clonar; se dibuja cuantas veces haga falta sin
/// volver a darle forma. Lo produce [`TextEngine::layout`].
#[derive(Clone, Debug)]
pub struct TextLayout {
    pub size: Size,
    /// Distancia del borde de arriba a la línea base de la primera línea.
    pub baseline: f32,
    /// Si se cortó con elipsis.
    pub truncated: bool,
    /// Datos del backend (glifos posicionados). Opaco para el resto de nido.
    #[doc(hidden)]
    pub inner: Arc<dyn std::any::Any + Send + Sync>,
}

impl TextLayout {
    /// La posición del cursor de texto (para campos editables): índice de byte → x lógico.
    pub fn x_for_index(&self, _byte: usize) -> f32 {
        todo!("W1-6")
    }

    /// Lo inverso: x lógico → índice de byte más cercano.
    pub fn index_for_x(&self, _x: f32) -> usize {
        todo!("W1-6")
    }
}

/// Sistema de fuentes + caché de layouts. Uno por proceso; vive en el hilo de la UI.
pub struct TextEngine {
    _private: (),
}

impl TextEngine {
    /// No lee las fuentes todavía: fontique usa la caché de fontconfig y carga perezoso.
    pub fn new(_theme_font: &nido_theme::Font) -> Self {
        todo!("W1-6")
    }

    /// Da forma a `text` con `style` dentro de `max_width` (lógico). Se cachea por
    /// `(text, style, max_width, scale)`; la segunda llamada igual no hace trabajo.
    pub fn layout(&mut self, _text: &str, _style: &TextStyle, _max_width: Option<f32>, _scale: f32) -> TextLayout {
        todo!("W1-6")
    }

    /// Ancho sin cortar, sin guardar en caché (para medir columnas).
    pub fn measure(&mut self, _text: &str, _style: &TextStyle) -> Size {
        todo!("W1-6")
    }

    /// Vacía la caché de layouts (al cambiar de tema o de escala).
    pub fn clear_cache(&mut self) {
        todo!("W1-6")
    }

    /// Límite de entradas en caché (LRU).
    pub fn set_cache_limit(&mut self, _entries: usize) {
        todo!("W1-6")
    }
}

/// Una imagen subida a la caché del lienzo (premultiplicada y lista para dibujar).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImageHandle(pub u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    /// Para miniaturas y fotos.
    #[default]
    Smooth,
    /// Para pixel art e iconos chicos a escala entera.
    Nearest,
}

/// Iconos del tema freedesktop (`Papirus`, `breeze`…), con caché por `(nombre, tamaño físico)`.
pub struct Icons {
    _private: (),
}

impl Icons {
    /// `theme`: nombre del tema de iconos; vacío = el de `gsettings`/`kdeglobals`, si no `hicolor`.
    pub fn new(_theme: &str) -> Self {
        todo!("W1-6")
    }

    /// Busca un icono por nombre (`folder-documents`, `image-png`) con sus alternativas
    /// (`image-x-generic`, `text-x-generic`). Devuelve una imagen al tamaño físico pedido.
    pub fn get(&mut self, _name: &str, _size_px: u32) -> Option<SharedImage> {
        todo!("W1-6")
    }

    /// El icono de un MIME (`image/png` → `image-png` → `image-x-generic`).
    pub fn for_mime(&mut self, _mime: &str, _size_px: u32) -> Option<SharedImage> {
        todo!("W1-6")
    }
}

/// El lienzo. Uno por superficie (ventana o popup).
pub struct Canvas {
    _private: (),
}

impl Canvas {
    /// `width`/`height` en píxeles **físicos**; `scale` es la escala fraccional del monitor.
    pub fn new(_backend: Backend, _width: u32, _height: u32, _scale: f32) -> Self {
        todo!("W1-6")
    }

    pub fn resize(&mut self, _width: u32, _height: u32, _scale: f32) {
        todo!("W1-6")
    }

    pub fn scale(&self) -> f32 {
        todo!("W1-6")
    }

    /// Tamaño lógico.
    pub fn size(&self) -> Size {
        todo!("W1-6")
    }

    /// Empieza un cuadro que solo redibuja `damage` (lógico). Vacío = todo.
    pub fn begin(&mut self, _damage: &[Rect]) {
        todo!("W1-6")
    }

    pub fn fill_rect(&mut self, _r: Rect, _c: Color) {
        todo!("W1-6")
    }

    pub fn fill_rounded(&mut self, _r: Rect, _radius: f32, _c: Color) {
        todo!("W1-6")
    }

    /// Borde de `width` lógico, por dentro de `r`.
    pub fn stroke_rounded(&mut self, _r: Rect, _radius: f32, _width: f32, _c: Color) {
        todo!("W1-6")
    }

    pub fn line(&mut self, _a: Point, _b: Point, _width: f32, _c: Color) {
        todo!("W1-6")
    }

    /// Sombra difusa bajo un rectángulo (menús, diálogos).
    pub fn shadow(&mut self, _r: Rect, _radius: f32, _blur: f32, _c: Color) {
        todo!("W1-6")
    }

    /// Dibuja texto con la esquina superior izquierda en `origin`.
    pub fn text(&mut self, _t: &TextLayout, _origin: Point, _c: Color) {
        todo!("W1-6")
    }

    /// Sube una imagen a la caché del lienzo. Misma `Arc` = mismo handle.
    pub fn upload(&mut self, _img: &SharedImage) -> ImageHandle {
        todo!("W1-6")
    }

    /// Libera imágenes que no se usaron en los últimos `frames` cuadros.
    pub fn evict_unused(&mut self, _frames: u32) {
        todo!("W1-6")
    }

    /// Dibuja una imagen ajustada dentro de `dst` conservando la proporción.
    pub fn image(&mut self, _h: &ImageHandle, _dst: Rect, _filter: Filter, _opacity: f32) {
        todo!("W1-6")
    }

    /// Recorta lo que se dibuje hasta el `clip_pop` correspondiente. Se pueden anidar.
    pub fn clip_push(&mut self, _r: Rect, _radius: f32) {
        todo!("W1-6")
    }

    pub fn clip_pop(&mut self) {
        todo!("W1-6")
    }

    /// Termina el cuadro. Devuelve el daño en píxeles **físicos** `(x, y, w, h)` para
    /// `wl_surface.damage_buffer`.
    pub fn finish(&mut self) -> Vec<(i32, i32, i32, i32)> {
        todo!("W1-6")
    }

    /// Los píxeles ARGB8888 premultiplicados (little-endian), fila por fila.
    pub fn pixels(&self) -> &[u8] {
        todo!("W1-6")
    }

    /// Guarda el lienzo como PNG (para `nido shot` y tests de snapshot).
    pub fn save_png(&self, _path: &std::path::Path) -> std::io::Result<()> {
        todo!("W1-6")
    }
}
