//! Imagen RGBA en memoria, compartible entre hilos (miniaturas, previews de plugins).

use std::sync::Arc;

/// Píxeles RGBA de 8 bits, **no** premultiplicados, fila por fila sin relleno.
/// `nido-px` la premultiplica al subirla a su caché.
#[derive(Clone, PartialEq, Eq)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Rgba {
    /// `None` si `data` no mide exactamente `width * height * 4`.
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Option<Self> {
        (data.len() as u64 == width as u64 * height as u64 * 4).then_some(Rgba { width, height, data })
    }
}

impl std::fmt::Debug for Rgba {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Rgba({}x{})", self.width, self.height)
    }
}

/// Lo que viaja en eventos: barato de clonar.
pub type SharedImage = Arc<Rgba>;

#[cfg(test)]
mod tests {
    #[test]
    fn tamano_valido() {
        assert!(super::Rgba::new(2, 2, vec![0; 16]).is_some());
        assert!(super::Rgba::new(2, 2, vec![0; 15]).is_none());
    }
}
