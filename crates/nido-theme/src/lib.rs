//! # nido-theme
//!
//! Tokens de tema: colores, medidas y fuentes. Se leen de `theme.toml` (normalmente generado
//! por matugen desde `templates/nido-theme.toml`). Lo que falte toma el valor de
//! `defaults/theme.toml`, así que la plantilla de matugen puede traer solo `[colors]`.
//!
//! **Contrato congelado (ola 0).** W1-9 implementa la recarga en vivo y la integración con
//! matugen; la forma de [`Theme`] no cambia sin RFC.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::sync::LazyLock;

pub const DEFAULT_THEME: &str = include_str!("../../../defaults/theme.toml");

static DEF: LazyLock<Theme> =
    LazyLock::new(|| toml::from_str(DEFAULT_THEME).expect("defaults/theme.toml debe ser válido y completo"));

/// Color RGBA de 8 bits, no premultiplicado.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color::rgba(0, 0, 0, 0);

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Color { r, g, b, a }
    }

    /// `#rrggbb` o `#rrggbbaa` (el `#` es opcional).
    pub fn parse(s: &str) -> Option<Color> {
        let h = s.trim().strip_prefix('#').unwrap_or(s.trim());
        if !(h.len() == 6 || h.len() == 8) || !h.is_ascii() {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
        Some(Color { r: byte(0)?, g: byte(2)?, b: byte(4)?, a: if h.len() == 8 { byte(6)? } else { 255 } })
    }

    pub fn with_alpha(self, a: u8) -> Color {
        Color { a, ..self }
    }

    /// Mezcla lineal en sRGB: `t = 0` es `self`, `t = 1` es `o`.
    pub fn mix(self, o: Color, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        let l = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Color { r: l(self.r, o.r), g: l(self.g, o.g), b: l(self.b, o.b), a: l(self.a, o.a) }
    }

    /// Luminancia relativa WCAG (0…1).
    pub fn luminance(self) -> f32 {
        let c = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * c(self.r) + 0.7152 * c(self.g) + 0.0722 * c(self.b)
    }

    /// Contraste WCAG entre dos colores opacos (1…21).
    pub fn contrast(self, o: Color) -> f32 {
        let (a, b) = (self.luminance(), o.luminance());
        let (hi, lo) = if a > b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }

    pub fn to_hex(self) -> String {
        if self.a == 255 {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Color::parse(&s)
            .ok_or_else(|| serde::de::Error::custom(format!("color no válido: {s:?} (se espera #rrggbb o #rrggbbaa)")))
    }
}

macro_rules! def_fields {
    ($m:ident, $path:ident: $ty:ty { $($f:ident: $t:ty),* $(,)? }) => {
        mod $m {
            #[allow(unused_imports)]
            use super::*;
            $(pub fn $f() -> $t { super::DEF.$path.$f.clone() })*
        }
    };
}

def_fields!(dc, colors: Colors {
    bg: Color, surface: Color, surface_alt: Color, fg: Color, fg_dim: Color, accent: Color, accent_fg: Color,
    selection: Color, selection_fg: Color, hover: Color, border: Color, danger: Color, warning: Color,
    success: Color, shadow: Color,
});
def_fields!(dmt, metrics: Metrics {
    radius: f32, radius_small: f32, padding: f32, gap: f32, row_height: f32, sidebar_row_height: f32,
    grid_icon: [f32; 5], list_icon: f32, border_width: f32,
});
def_fields!(df, font: Font { family: String, size: f32, size_small: f32, monospace: String });

mod dt {
    pub fn colors() -> super::Colors {
        super::DEF.colors.clone()
    }
    pub fn metrics() -> super::Metrics {
        super::DEF.metrics.clone()
    }
    pub fn font() -> super::Font {
        super::DEF.font.clone()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    #[serde(default = "dt::colors")]
    pub colors: Colors,
    #[serde(default = "dt::metrics")]
    pub metrics: Metrics,
    #[serde(default = "dt::font")]
    pub font: Font,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Colors {
    #[serde(default = "dc::bg")]
    pub bg: Color,
    #[serde(default = "dc::surface")]
    pub surface: Color,
    #[serde(default = "dc::surface_alt")]
    pub surface_alt: Color,
    #[serde(default = "dc::fg")]
    pub fg: Color,
    #[serde(default = "dc::fg_dim")]
    pub fg_dim: Color,
    #[serde(default = "dc::accent")]
    pub accent: Color,
    #[serde(default = "dc::accent_fg")]
    pub accent_fg: Color,
    #[serde(default = "dc::selection")]
    pub selection: Color,
    #[serde(default = "dc::selection_fg")]
    pub selection_fg: Color,
    #[serde(default = "dc::hover")]
    pub hover: Color,
    #[serde(default = "dc::border")]
    pub border: Color,
    #[serde(default = "dc::danger")]
    pub danger: Color,
    #[serde(default = "dc::warning")]
    pub warning: Color,
    #[serde(default = "dc::success")]
    pub success: Color,
    #[serde(default = "dc::shadow")]
    pub shadow: Color,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metrics {
    #[serde(default = "dmt::radius")]
    pub radius: f32,
    #[serde(default = "dmt::radius_small")]
    pub radius_small: f32,
    #[serde(default = "dmt::padding")]
    pub padding: f32,
    #[serde(default = "dmt::gap")]
    pub gap: f32,
    #[serde(default = "dmt::row_height")]
    pub row_height: f32,
    #[serde(default = "dmt::sidebar_row_height")]
    pub sidebar_row_height: f32,
    /// Lado del icono en la cuadrícula, por nivel de zoom (0…4).
    #[serde(default = "dmt::grid_icon")]
    pub grid_icon: [f32; 5],
    #[serde(default = "dmt::list_icon")]
    pub list_icon: f32,
    #[serde(default = "dmt::border_width")]
    pub border_width: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Font {
    #[serde(default = "df::family")]
    pub family: String,
    #[serde(default = "df::size")]
    pub size: f32,
    #[serde(default = "df::size_small")]
    pub size_small: f32,
    #[serde(default = "df::monospace")]
    pub monospace: String,
}

impl Default for Theme {
    fn default() -> Self {
        DEF.clone()
    }
}

#[derive(Debug, thiserror::Error)]
#[error("theme.toml: {0}")]
pub struct ThemeError(#[from] pub toml::de::Error);

impl Theme {
    /// Parsea un `theme.toml`. Lo que falte toma el valor por defecto.
    pub fn from_toml(s: &str) -> Result<Theme, ThemeError> {
        Ok(toml::from_str(s)?)
    }

    /// Lado del icono de la cuadrícula para un zoom (se recorta a 0…4).
    pub fn grid_icon(&self, zoom: u8) -> f32 {
        self.metrics.grid_icon[(zoom as usize).min(4)]
    }

    /// Avisos de legibilidad: pares de colores con contraste menor a 4.5:1.
    pub fn contrast_warnings(&self) -> Vec<String> {
        let c = &self.colors;
        [
            ("fg/bg", c.fg, c.bg),
            ("fg/surface", c.fg, c.surface),
            ("accent_fg/accent", c.accent_fg, c.accent),
            ("selection_fg/selection", c.selection_fg, c.selection),
        ]
        .into_iter()
        .filter_map(|(n, a, b)| {
            let r = a.contrast(b);
            (r < 4.5).then(|| format!("{n}: contraste {r:.1}:1 (mínimo 4.5:1)"))
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colores() {
        assert_eq!(Color::parse("#ff8000"), Some(Color::rgba(255, 128, 0, 255)));
        assert_eq!(Color::parse("ff800080"), Some(Color::rgba(255, 128, 0, 128)));
        assert_eq!(Color::parse("#ff80"), None);
        assert_eq!(Color::parse("#zzzzzz"), None);
        assert_eq!(Color::parse("#ñañaña"), None);
        assert_eq!(Color::rgba(255, 128, 0, 128).to_hex(), "#ff800080");
        assert!((Color::rgba(0, 0, 0, 255).contrast(Color::rgba(255, 255, 255, 255)) - 21.0).abs() < 0.01);
    }

    #[test]
    fn defaults_y_parcial() {
        let t = Theme::default();
        assert!(t.contrast_warnings().is_empty(), "{:?}", t.contrast_warnings());
        let p = Theme::from_toml("[colors]\naccent = \"#00ff00\"").unwrap();
        assert_eq!(p.colors.accent, Color::rgba(0, 255, 0, 255));
        assert_eq!(p.colors.bg, t.colors.bg);
        assert_eq!(p.metrics, t.metrics);
        assert!(Theme::from_toml("[colors]\nacent = \"#00ff00\"").is_err());
    }

    #[test]
    fn plantilla_de_matugen_tiene_las_mismas_claves() {
        let tpl = include_str!("../../../templates/nido-theme.toml");
        let t = Theme::default();
        let def = toml::to_string(&t.colors).unwrap();
        for line in def.lines() {
            let key = line.split('=').next().unwrap().trim();
            assert!(tpl.contains(&format!("\n{key} = ")), "a la plantilla de matugen le falta {key}");
        }
    }
}
