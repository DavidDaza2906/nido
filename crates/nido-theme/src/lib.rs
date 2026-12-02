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

    /// Mueve `self` hacia blanco o negro (lo que más contraste dé contra `fondo`) lo mínimo
    /// necesario para llegar a `min`:1. Si ya cumple, no cambia. Conserva el matiz en lo posible.
    pub fn with_min_contrast(self, fondo: Color, min: f32) -> Color {
        if self.contrast(fondo) >= min {
            return self;
        }
        let negro = Color::rgba(0, 0, 0, self.a);
        let blanco = Color::rgba(255, 255, 255, self.a);
        let destino = if blanco.contrast(fondo) >= negro.contrast(fondo) { blanco } else { negro };
        for paso in 1..=50 {
            let c = self.mix(destino, paso as f32 / 50.0);
            if c.contrast(fondo) >= min {
                return c;
            }
        }
        destino
    }

    /// Blanco o negro, el que mejor se lea sobre `self`.
    pub fn readable_on(self) -> Color {
        let (b, n) = (Color::rgba(255, 255, 255, 255), Color::rgba(0, 0, 0, 255));
        if b.contrast(self) >= n.contrast(self) { b } else { n }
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
            .ok_or_else(|| serde::de::Error::custom(format!("invalid color: {s:?} (expected #rrggbb or #rrggbbaa)")))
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
    /// Efectos opcionales: brillo de vidrio, degradados e imagen de fondo.
    #[serde(default, skip_serializing_if = "Effects::is_empty")]
    pub effects: Effects,
    /// Opacidad de la barra lateral (0.3…1), de `config.toml`, no del tema: con menos de 1
    /// el compositor desenfoca lo que hay detrás si tiene blur.
    #[serde(skip, default = "uno")]
    pub sidebar_opacity: f32,
    /// Radio de las esquinas del área de archivos, ya resuelto (de `config.toml`).
    #[serde(skip, default = "diez")]
    pub inner_radius: f32,
}

fn diez() -> f32 {
    10.0
}

fn uno() -> f32 {
    1.0
}

/// `[effects]` del tema: lo que va más allá de colores planos. Todo es opcional.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Effects {
    /// Brillo de vidrio (Frutiger Aero): la mitad de arriba de los botones, la barra superior
    /// y la selección lleva un reflejo blanco y un borde de luz.
    pub gloss: bool,
    /// Degradado vertical `[arriba, abajo]` de la barra superior y la de abajo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toolbar_gradient: Option<[Color; 2]>,
    /// Degradado vertical `[arriba, abajo]` de la barra lateral.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_gradient: Option<[Color; 2]>,
    /// Imagen detrás de toda la ventana (png, jpeg o webp), cubriéndola. Una ruta relativa es
    /// relativa a la carpeta de la configuración. Los colores con alpha dejan verla.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_image: Option<String>,
    /// Marco ornamental de las tarjetas flotantes, de este color: dos filetes (uno fino por
    /// dentro) y un adorno en cada esquina, como la encuadernación de un libro antiguo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<Color>,
    /// Gema engastada en cada esquina del marco (con `frame`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_gem: Option<Color>,
    /// Imagen del ornamento de la esquina de arriba a la izquierda del marco (png con alpha);
    /// nido la refleja para las otras tres. Reemplaza los rombos y las gemas. Relativa a la
    /// carpeta de la configuración, como `background_image`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_corner: Option<String>,
    /// Imagen (png con alpha) que reemplaza el dibujo de las carpetas; cuadrada, se escala.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_image: Option<String>,
    /// Imagen que reemplaza la hoja de los iconos de archivo; la etiqueta de la extensión va
    /// encima, abajo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_image: Option<String>,
    /// Textura de la barra superior y la de estado (cubre, recortada).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toolbar_image: Option<String>,
    /// Textura del panel lateral.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_image: Option<String>,
    /// Lado del ornamento de esquina en px lógicos (la imagen se escala a esto).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_corner_size: Option<f32>,
    /// Cada icono de la cuadrícula va en una ranura hundida, como un inventario; la elegida
    /// se enciende con el color `accent`.
    pub slots: bool,
}

impl Effects {
    pub fn is_empty(&self) -> bool {
        *self == Effects::default()
    }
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
    /// Color de las carpetas; sin él, neutras (sale de `fg_dim`). Un plugin con
    /// `view.folder_color` lo pisa.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<Color>,
    /// Fondo del lugar seleccionado en la barra lateral; sin él, `accent` con alpha 56.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_selection: Option<Color>,
    /// Color de las hojas de los iconos de archivo (`icon_style = "nido"`); sin él, blanco.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<Color>,
    /// Fondo de la barra superior y la de abajo con `sidebar_style = "unified"` o
    /// `"floating"`; sin él, `bg` (del mismo color que los archivos).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolbar: Option<Color>,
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
    /// Archivos de fuente que trae el tema (.ttf/.otf), relativos a la carpeta de la
    /// configuración; también se cargan solos los de su carpeta `fonts/`. Así un tema puede
    /// usar una letra que no está instalada.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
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

    /// El tema con los fondos (`bg`, `surface`, `surface_alt`) a esta opacidad (0.3…1).
    ///
    /// Cada zona de la ventana es fondo sobre fondo dos veces (el contenedor y el widget), así
    /// que cada capa lleva `1 - (1 - o)^(1/2)`: las dos juntas dan `o`.
    pub fn with_background_opacity(mut self, o: f32) -> Theme {
        let o = if o.is_finite() { o.clamp(0.3, 1.0) } else { 1.0 };
        if o >= 1.0 {
            return self;
        }
        let layer = 1.0 - (1.0 - o).sqrt();
        let c = &mut self.colors;
        for col in [&mut c.bg, &mut c.surface, &mut c.surface_alt] {
            *col = col.with_alpha((col.a as f32 * layer).round() as u8);
        }
        self
    }

    /// El tema con la barra lateral a esta opacidad (0.3…1).
    pub fn with_sidebar_opacity(mut self, o: f32) -> Theme {
        self.sidebar_opacity = if o.is_finite() { o.clamp(0.3, 1.0) } else { 1.0 };
        self
    }

    pub fn with_inner_radius(mut self, r: f32) -> Theme {
        self.inner_radius = if r.is_finite() { r.clamp(0.0, 40.0) } else { 10.0 };
        self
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
            (r < 4.5).then(|| format!("{n}: contrast {r:.1}:1 (minimum 4.5:1)"))
        })
        .collect()
    }
}

/// Variante del tema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    Dark,
    Light,
}

/// Paleta clara base (Material 3 «baseline»), para quien quiera un tema claro sin matugen.
pub const LIGHT_THEME: &str = r##"
[colors]
bg = "#fef7ff"
surface = "#f7f2fa"
surface_alt = "#ece6f0"
fg = "#1d1b20"
fg_dim = "#49454f"
accent = "#6750a4"
accent_fg = "#ffffff"
selection = "#eaddff"
selection_fg = "#21005d"
hover = "#00000014"
border = "#cac4d0"
danger = "#b3261e"
warning = "#7d5700"
success = "#386a20"
shadow = "#00000040"
"##;

/// Contraste mínimo para texto principal (WCAG AA).
const MIN_TEXTO: f32 = 4.5;
/// Contraste mínimo para texto secundario e iconos de estado.
const MIN_SECUNDARIO: f32 = 3.0;

/// Error al cargar un `theme.toml` desde disco.
#[derive(Debug, thiserror::Error)]
pub enum ThemeLoadError {
    #[error("could not read {0}: {1}")]
    Io(std::path::PathBuf, #[source] std::io::Error),
    #[error(transparent)]
    Parse(#[from] ThemeError),
}

impl Theme {
    /// Tema por defecto de la variante pedida.
    pub fn variant(v: Variant) -> Theme {
        match v {
            Variant::Dark => Theme::default(),
            Variant::Light => Theme::from_toml(LIGHT_THEME).expect("LIGHT_THEME debe ser válido"),
        }
    }

    /// `true` si el fondo es más oscuro que el texto.
    pub fn is_dark(&self) -> bool {
        self.colors.bg.luminance() < self.colors.fg.luminance()
    }

    /// Color de fondo bajo el puntero sobre `base`: mezcla 8 % con el texto.
    pub fn hover_over(&self, base: Color) -> Color {
        base.mix(self.colors.fg.with_alpha(base.a), 0.08)
    }

    /// Fondo de selección sobre `base`: mezcla 28 % con el acento.
    pub fn selection_over(&self, base: Color) -> Color {
        base.mix(self.colors.accent.with_alpha(base.a), 0.28)
    }

    /// Versión atenuada de `c` (elementos deshabilitados): se acerca 55 % al fondo.
    pub fn dimmed(&self, c: Color) -> Color {
        c.mix(self.colors.bg.with_alpha(c.a), 0.55)
    }

    /// Corrige los pares de colores con poco contraste moviendo el color de primer plano.
    /// Devuelve una línea por cada corrección hecha (vacío si la paleta ya era legible).
    pub fn ensure_contrast(&mut self) -> Vec<String> {
        let mut avisos = Vec::new();
        let c = &mut self.colors;
        macro_rules! arreglar {
            ($n:expr, $fg:ident, $bg:expr, $min:expr) => {{
                let fondo: Color = $bg;
                let antes = c.$fg;
                let ahora = antes.with_min_contrast(fondo, $min);
                if ahora != antes {
                    avisos.push(format!(
                        "{}: contrast {:.1}:1 corrected to {:.1}:1 ({} -> {})",
                        $n,
                        antes.contrast(fondo),
                        ahora.contrast(fondo),
                        antes.to_hex(),
                        ahora.to_hex()
                    ));
                    c.$fg = ahora;
                }
            }};
        }
        arreglar!("fg/bg", fg, c.bg, MIN_TEXTO);
        arreglar!("fg/surface", fg, c.surface, MIN_TEXTO);
        arreglar!("fg/surface_alt", fg, c.surface_alt, MIN_TEXTO);
        arreglar!("fg_dim/bg", fg_dim, c.bg, MIN_SECUNDARIO);
        arreglar!("fg_dim/surface", fg_dim, c.surface, MIN_SECUNDARIO);
        arreglar!("accent/bg", accent, c.bg, MIN_SECUNDARIO);
        arreglar!("danger/bg", danger, c.bg, MIN_SECUNDARIO);
        arreglar!("warning/bg", warning, c.bg, MIN_SECUNDARIO);
        arreglar!("success/bg", success, c.bg, MIN_SECUNDARIO);
        // Después de mover accent, su texto debe seguir siendo legible.
        arreglar!("accent_fg/accent", accent_fg, c.accent, MIN_TEXTO);
        arreglar!("selection_fg/selection", selection_fg, c.selection, MIN_TEXTO);
        avisos
    }

    /// Devuelve al valor por defecto las métricas y tamaños de fuente no finitos (`nan`, `inf`)
    /// o negativos (los tamaños de fuente tampoco pueden ser 0): romperían el layout.
    pub fn sanitize_metrics(&mut self) -> Vec<String> {
        let mut avisos = Vec::new();
        let mut fijar = |nombre: String, v: &mut f32, def: f32, min_excl: bool| {
            let malo = !v.is_finite() || *v < 0.0 || (min_excl && *v == 0.0);
            if malo {
                avisos.push(format!("{nombre}: invalid value {v}, using the default {def}"));
                *v = def;
            }
        };
        let (m, dm) = (&mut self.metrics, &DEF.metrics);
        fijar("metrics.radius".into(), &mut m.radius, dm.radius, false);
        fijar("metrics.radius_small".into(), &mut m.radius_small, dm.radius_small, false);
        fijar("metrics.padding".into(), &mut m.padding, dm.padding, false);
        fijar("metrics.gap".into(), &mut m.gap, dm.gap, false);
        fijar("metrics.row_height".into(), &mut m.row_height, dm.row_height, false);
        fijar("metrics.sidebar_row_height".into(), &mut m.sidebar_row_height, dm.sidebar_row_height, false);
        for (i, (v, d)) in m.grid_icon.iter_mut().zip(dm.grid_icon).enumerate() {
            fijar(format!("metrics.grid_icon[{i}]"), v, d, false);
        }
        fijar("metrics.list_icon".into(), &mut m.list_icon, dm.list_icon, false);
        fijar("metrics.border_width".into(), &mut m.border_width, dm.border_width, false);
        fijar("font.size".into(), &mut self.font.size, DEF.font.size, true);
        fijar("font.size_small".into(), &mut self.font.size_small, DEF.font.size_small, true);
        avisos
    }

    /// Parsea, sanea las métricas, corrige el contraste y devuelve el tema junto a lo que se
    /// corrigió.
    pub fn from_toml_fixed(s: &str) -> Result<(Theme, Vec<String>), ThemeError> {
        let mut t = Theme::from_toml(s)?;
        let mut avisos = t.sanitize_metrics();
        avisos.extend(t.ensure_contrast());
        Ok((t, avisos))
    }

    /// Lee y corrige un `theme.toml` desde `path`.
    pub fn load_file(path: &std::path::Path) -> Result<(Theme, Vec<String>), ThemeLoadError> {
        let s = std::fs::read_to_string(path).map_err(|e| ThemeLoadError::Io(path.to_path_buf(), e))?;
        Ok(Theme::from_toml_fixed(&s)?)
    }

    /// Como [`Theme::load_file`], pero ante cualquier error devuelve el tema por defecto y el
    /// motivo como aviso: una paleta rota no debe tumbar la ventana.
    pub fn load_or_default(path: &std::path::Path) -> (Theme, Vec<String>) {
        match Theme::load_file(path) {
            Ok(r) => r,
            Err(e) => (Theme::default(), vec![format!("using the default theme: {e}")]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metricas_no_finitas_vuelven_al_defecto() {
        let (t, avisos) = Theme::from_toml_fixed("[metrics]\npadding = nan\ngap = -inf\n[font]\nsize = inf\n").unwrap();
        assert_eq!(t.metrics.padding, Theme::default().metrics.padding);
        assert_eq!(t.metrics.gap, Theme::default().metrics.gap);
        assert_eq!(t.font.size, Theme::default().font.size);
        assert_eq!(avisos.iter().filter(|a| a.contains("invalid value")).count(), 3, "{avisos:?}");
    }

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
        // `sidebar_selection` es opcional.
        assert_eq!(t.colors.sidebar_selection, None);
        let s = Theme::from_toml("[colors]\nsidebar_selection = \"#0000001a\"").unwrap();
        assert_eq!(s.colors.sidebar_selection, Some(Color::rgba(0, 0, 0, 0x1a)));
    }

    #[test]
    fn corrige_poco_contraste() {
        let (t, av) =
            Theme::from_toml_fixed("[colors]\nfg = \"#222222\"\nbg = \"#141318\"\nsurface = \"#1c1b20\"").unwrap();
        assert!(!av.is_empty());
        assert!(t.contrast_warnings().is_empty(), "{:?}", t.contrast_warnings());
        let (_, av) = Theme::from_toml_fixed(DEFAULT_THEME).unwrap();
        assert!(av.is_empty(), "{av:?}");
    }

    #[test]
    fn variantes_y_derivados() {
        let (d, l) = (Theme::variant(Variant::Dark), Theme::variant(Variant::Light));
        assert!(d.is_dark() && !l.is_dark());
        assert!(l.contrast_warnings().is_empty());
        let (_, av) = Theme::from_toml_fixed(LIGHT_THEME).unwrap();
        assert!(av.is_empty(), "{av:?}");
        let h = d.hover_over(d.colors.bg);
        assert!(h.luminance() > d.colors.bg.luminance());
        assert!(l.dimmed(l.colors.fg).contrast(l.colors.bg) < l.colors.fg.contrast(l.colors.bg));
        assert_eq!(Color::rgba(250, 250, 250, 255).readable_on(), Color::rgba(0, 0, 0, 255));
    }

    #[test]
    fn carga_desde_disco_y_tolera_errores() {
        let dir = std::env::temp_dir().join(format!("nido-theme-lib-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ok = dir.join("ok.toml");
        std::fs::write(&ok, "[colors]\naccent = \"#00ff00\"").unwrap();
        assert_eq!(Theme::load_file(&ok).unwrap().0.colors.accent, Color::rgba(0, 255, 0, 255));
        let mal = dir.join("mal.toml");
        std::fs::write(&mal, "[colors\nx").unwrap();
        let (t, av) = Theme::load_or_default(&mal);
        assert_eq!(t, Theme::default());
        assert_eq!(av.len(), 1);
        let (t, av) = Theme::load_or_default(&dir.join("no-existe.toml"));
        assert_eq!((t, av.len()), (Theme::default(), 1));
        std::fs::remove_dir_all(&dir).unwrap();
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
