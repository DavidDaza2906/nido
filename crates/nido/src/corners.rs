//! El radio de las esquinas internas. Wayland no dice cuánto redondea el compositor las
//! ventanas; Hyprland sí, por su socket, así que con `"auto"` se le pregunta a él.

use nido_core::config::InnerRadius;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

const FALLBACK: f32 = 10.0;

pub fn inner_radius(r: InnerRadius) -> f32 {
    match r {
        InnerRadius::Px(v) if v.is_finite() && v >= 0.0 => v,
        InnerRadius::Px(_) => FALLBACK,
        InnerRadius::Word(_) => hyprland_rounding().unwrap_or(FALLBACK),
    }
}

/// `decoration:rounding` de Hyprland, si nido corre en él.
fn hyprland_rounding() -> Option<f32> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    let run = std::env::var("XDG_RUNTIME_DIR").ok()?;
    let mut s = UnixStream::connect(format!("{run}/hypr/{sig}/.socket.sock")).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(200))).ok()?;
    s.set_write_timeout(Some(Duration::from_millis(200))).ok()?;
    s.write_all(b"j/getoption decoration:rounding").ok()?;
    let mut out = String::new();
    s.read_to_string(&mut out).ok()?;
    parse(&out)
}

fn parse(json: &str) -> Option<f32> {
    let i = json.find("\"int\"")?;
    let rest = json[i + 5..].trim_start().strip_prefix(':')?.trim_start();
    let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '-')).unwrap_or(rest.len());
    let v: f32 = rest[..end].parse().ok()?;
    (v >= 0.0).then_some(v.min(40.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lee_el_radio_de_hyprland_y_respeta_el_numero() {
        assert_eq!(parse(r#"{"option": "decoration:rounding", "int": 14, "set": true}"#), Some(14.0));
        assert_eq!(parse("{}"), None);
        assert_eq!(inner_radius(InnerRadius::Px(6.0)), 6.0);
    }
}
