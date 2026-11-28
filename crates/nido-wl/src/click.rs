//! Contar clics (simple, doble, triple) a partir de `PointerKind::Down` y `time_ms`.
//!
//! `UiEvent` no trae el número de clic: la UI lo calcula. Este contador es la regla de
//! referencia, para que el binario o la UI usen la misma (yami usa la misma idea).

use nido_core::geom::Point;
use nido_core::input::Button;

/// Ventana de tiempo para encadenar clics, en ms (la de GTK por omisión).
pub const DOUBLE_CLICK_MS: u32 = 400;
/// Distancia máxima en unidades lógicas entre clics encadenados.
pub const DOUBLE_CLICK_DIST: f32 = 4.0;

#[derive(Clone, Debug, Default)]
pub struct ClickCounter {
    last: Option<(Button, Point, u32)>,
    count: u8,
}

impl ClickCounter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registra un botón apretado y devuelve el número de clic (1, 2, 3, y vuelve a 1).
    pub fn press(&mut self, button: Button, pos: Point, time_ms: u32) -> u8 {
        let chained = self.last.is_some_and(|(b, p, t)| {
            b == button
                && time_ms.wrapping_sub(t) <= DOUBLE_CLICK_MS
                && (p.x - pos.x).abs() <= DOUBLE_CLICK_DIST
                && (p.y - pos.y).abs() <= DOUBLE_CLICK_DIST
        });
        self.count = if chained && self.count < 3 { self.count + 1 } else { 1 };
        self.last = Some((button, pos, time_ms));
        self.count
    }

    /// Olvida la cadena (por ejemplo al salir el puntero de la superficie).
    pub fn reset(&mut self) {
        self.last = None;
        self.count = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doble_y_triple() {
        let mut c = ClickCounter::new();
        let p = Point::new(10.0, 10.0);
        assert_eq!(c.press(Button::Left, p, 1000), 1);
        assert_eq!(c.press(Button::Left, Point::new(11.0, 12.0), 1200), 2);
        assert_eq!(c.press(Button::Left, p, 1500), 3);
        assert_eq!(c.press(Button::Left, p, 1600), 1);
        // Demasiado lento.
        assert_eq!(c.press(Button::Left, p, 2100), 1);
        // Otro botón.
        assert_eq!(c.press(Button::Right, p, 2200), 1);
        // Demasiado lejos.
        assert_eq!(c.press(Button::Right, Point::new(30.0, 10.0), 2300), 1);
        c.reset();
        assert_eq!(c.press(Button::Right, Point::new(30.0, 10.0), 2400), 1);
    }
}
