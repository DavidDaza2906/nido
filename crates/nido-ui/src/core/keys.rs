//! Del evento al keymap: armar el `KeyChord`, contar clics (doble clic), traducir la rueda y
//! completar los argumentos de destino (`pane`, `entry`…) según el hit-test.

use nido_core::action::ActionArgs;
use nido_core::geom::Point;
use nido_core::ids::PaneId;
use nido_core::input::{Button, KeyChord, KeyName, Mods, MouseTrigger};

/// Dos clics más cerca que esto (en ms) son un doble clic.
pub const DOUBLE_CLICK_MS: u32 = 400;
/// … y a menos de esta distancia (lógica).
pub const DOUBLE_CLICK_DIST: f32 = 4.0;

/// El atajo que corresponde a una tecla.
pub fn chord(key: &KeyName, mods: Mods) -> KeyChord {
    KeyChord { mods, key: key.clone() }
}

/// Cuenta clics para distinguir clic y doble clic. Un tercer clic rápido vuelve a contar 1
/// (el keymap solo conoce `x2`).
#[derive(Clone, Debug, Default)]
pub struct ClickTracker {
    last: Option<(Button, Point, u32, u8)>,
}

impl ClickTracker {
    /// Registra un botón apretado y devuelve 1 o 2.
    pub fn press(&mut self, b: Button, p: Point, time_ms: u32) -> u8 {
        let count = match self.last {
            Some((lb, lp, lt, n))
                if lb == b
                    && n == 1
                    && time_ms.wrapping_sub(lt) <= DOUBLE_CLICK_MS
                    && (lp.x - p.x).abs() <= DOUBLE_CLICK_DIST
                    && (lp.y - p.y).abs() <= DOUBLE_CLICK_DIST =>
            {
                2
            }
            _ => 1,
        };
        self.last = Some((b, p, time_ms, count));
        count
    }
}

/// Los disparadores de rueda de un scroll. Solo cuenta la rueda con pasos (`discrete`): el
/// scroll continuo del touchpad no dispara atajos (si no, `ctrl+mouse:wheelup` haría zoom
/// decenas de veces por gesto). En Wayland, positivo = hacia abajo / derecha.
pub fn wheel_triggers(discrete_x: i32, discrete_y: i32) -> Vec<MouseTrigger> {
    let mut v = vec![];
    if discrete_y < 0 {
        v.push(MouseTrigger::WheelUp);
    } else if discrete_y > 0 {
        v.push(MouseTrigger::WheelDown);
    }
    if discrete_x < 0 {
        v.push(MouseTrigger::WheelLeft);
    } else if discrete_x > 0 {
        v.push(MouseTrigger::WheelRight);
    }
    v
}

/// Los argumentos del keymap completados con el destino, sin pisar lo que ya trae el
/// keymap: primero `pane`, después lo que aporta la hoja bajo el puntero (`entry`…).
pub fn with_target(base: &ActionArgs, pane: Option<PaneId>, extra: &ActionArgs) -> ActionArgs {
    let mut a = base.clone();
    if let Some(p) = pane {
        a = a.with_default("pane", ActionArgs::id_value(p.0));
    }
    for (k, v) in &extra.0 {
        a = a.with_default(k, v.clone());
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doble_clic() {
        let mut c = ClickTracker::default();
        let p = Point::new(10.0, 10.0);
        assert_eq!(c.press(Button::Left, p, 1000), 1);
        assert_eq!(c.press(Button::Left, Point::new(12.0, 11.0), 1200), 2);
        // El tercero vuelve a empezar.
        assert_eq!(c.press(Button::Left, p, 1300), 1);
        // Muy tarde.
        assert_eq!(c.press(Button::Left, p, 2000), 1);
        // Otro botón.
        assert_eq!(c.press(Button::Right, p, 2100), 1);
        // Muy lejos.
        assert_eq!(c.press(Button::Right, Point::new(40.0, 10.0), 2150), 1);
    }

    #[test]
    fn rueda() {
        assert_eq!(wheel_triggers(0, -120), vec![MouseTrigger::WheelUp]);
        assert_eq!(wheel_triggers(120, 0), vec![MouseTrigger::WheelRight]);
        assert!(wheel_triggers(0, 0).is_empty());
    }

    #[test]
    fn destino_no_pisa_el_keymap() {
        let base = ActionArgs::new().with("pane", 1i64);
        let extra = ActionArgs::new().with("entry", 42i64).with("pane", 9i64);
        let a = with_target(&base, Some(PaneId(5)), &extra);
        assert_eq!(a.int("pane"), Some(1));
        assert_eq!(a.int("entry"), Some(42));
    }
}
