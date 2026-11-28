//! Renderiza `templates/nido-theme.toml` y comprueba que el resultado parsea sin avisos graves.
//! Con matugen instalado se usa de verdad (a un directorio temporal propio); sin él, se
//! sustituyen las mismas variables con una paleta de ejemplo.

use nido_theme::{Color, Theme};
use std::path::{Path, PathBuf};
use std::process::Command;

const PLANTILLA: &str = include_str!("../../../templates/nido-theme.toml");

fn plantilla_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/nido-theme.toml")
}

/// Directorio temporal propio, borrado al soltarlo.
struct Tmp(PathBuf);
impl Tmp {
    fn nuevo(nombre: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("nido-theme-{nombre}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("crear dir temporal");
        Tmp(d)
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn hay_matugen() -> bool {
    Command::new("matugen").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

/// Ejecuta matugen sobre un color semilla y devuelve el theme.toml generado.
fn con_matugen(semilla: &str, modo: &str, tipo: &str) -> String {
    let tmp = Tmp::nuevo(&format!("mt-{}-{modo}-{tipo}", semilla.trim_start_matches('#')));
    let out = tmp.0.join("theme.toml");
    let cfg = tmp.0.join("config.toml");
    std::fs::write(
        &cfg,
        format!(
            "[config]\n[templates.nido]\ninput_path = '{}'\noutput_path = '{}'\n",
            plantilla_path().display(),
            out.display()
        ),
    )
    .unwrap();
    let r = Command::new("matugen")
        .args(["-q", "-c"])
        .arg(&cfg)
        .args(["-m", modo, "-t", tipo, "color", "hex", semilla])
        .output()
        .expect("lanzar matugen");
    assert!(r.status.success(), "matugen falló: {}", String::from_utf8_lossy(&r.stderr));
    std::fs::read_to_string(&out).expect("matugen no generó theme.toml")
}

/// Sustituye `{{ colors.X.default.hex }}` con una paleta de ejemplo (tonal spot oscuro de #6750a4).
fn sustituir(paleta: &[(&str, &str)]) -> String {
    let mut s = PLANTILLA.to_string();
    for (k, v) in paleta {
        s = s.replace(&format!("{{{{ colors.{k}.default.hex }}}}"), v);
    }
    assert!(!s.contains("{{"), "quedaron variables sin sustituir:\n{s}");
    s
}

const OSCURA: &[(&str, &str)] = &[
    ("surface", "#141218"),
    ("surface_container_low", "#1d1b20"),
    ("surface_container_high", "#2b292f"),
    ("on_surface", "#e6e0e9"),
    ("on_surface_variant", "#cac4cf"),
    ("primary", "#cfbdfe"),
    ("on_primary", "#36275d"),
    ("primary_container", "#4d3d75"),
    ("on_primary_container", "#e9ddff"),
    ("outline_variant", "#49454e"),
    ("error", "#ffb4ab"),
    ("tertiary", "#efb8c8"),
    ("secondary", "#cbc2db"),
    ("shadow", "#000000"),
];

const CLARA: &[(&str, &str)] = &[
    ("surface", "#fef7ff"),
    ("surface_container_low", "#f7f2fa"),
    ("surface_container_high", "#ece6f0"),
    ("on_surface", "#1d1b20"),
    ("on_surface_variant", "#49454f"),
    ("primary", "#6750a4"),
    ("on_primary", "#ffffff"),
    ("primary_container", "#eaddff"),
    ("on_primary_container", "#4f378b"),
    ("outline_variant", "#cac4d0"),
    ("error", "#ba1a1a"),
    ("tertiary", "#7e5260"),
    ("secondary", "#625b71"),
    ("shadow", "#000000"),
];

/// Avisos graves: contraste por debajo de 3:1 en texto principal o secundario.
fn graves(t: &Theme) -> Vec<String> {
    let c = &t.colors;
    [
        ("fg/bg", c.fg, c.bg),
        ("fg/surface", c.fg, c.surface),
        ("fg_dim/bg", c.fg_dim, c.bg),
        ("accent_fg/accent", c.accent_fg, c.accent),
        ("selection_fg/selection", c.selection_fg, c.selection),
    ]
    .into_iter()
    .filter(|(_, a, b)| a.contrast(*b) < 3.0)
    .map(|(n, a, b)| format!("{n}: {:.1}:1", a.contrast(b)))
    .collect()
}

#[test]
fn sustitucion_oscura_y_clara_parsean_sin_avisos() {
    for (nombre, paleta) in [("oscura", OSCURA), ("clara", CLARA)] {
        let toml = sustituir(paleta);
        let t = Theme::from_toml(&toml).unwrap_or_else(|e| panic!("{nombre}: {e}"));
        assert!(t.contrast_warnings().is_empty(), "{nombre}: {:?}", t.contrast_warnings());
        // hover y shadow llevan canal alfa añadido por la plantilla.
        assert_eq!(t.colors.hover.a, 0x14, "{nombre}");
        assert_eq!(t.colors.shadow.a, 0x66, "{nombre}");
        assert_eq!(t.is_dark(), nombre == "oscura");
        let (_, av) = Theme::from_toml_fixed(&toml).unwrap();
        assert!(av.is_empty(), "{nombre}: {av:?}");
    }
}

#[test]
fn la_plantilla_oscura_coincide_con_el_default() {
    // El default oscuro y la salida de matugen para #6750a4 deben ser primos hermanos:
    // el acento sigue siendo claro sobre fondo oscuro.
    let t = Theme::from_toml(&sustituir(OSCURA)).unwrap();
    assert!(t.colors.accent.luminance() > t.colors.bg.luminance());
}

#[test]
fn matugen_real_genera_temas_validos() {
    if !hay_matugen() {
        eprintln!("matugen no está instalado: se omite la prueba con matugen real");
        return;
    }
    let mut revisados = 0;
    for semilla in ["#6750a4", "#ffeb3b", "#00ff00", "#101010", "#f5f5f5", "#ff0000", "#0088ff"] {
        for modo in ["dark", "light"] {
            for tipo in ["scheme-tonal-spot", "scheme-monochrome", "scheme-fruit-salad"] {
                let toml = con_matugen(semilla, modo, tipo);
                let ctx = format!("{semilla} {modo} {tipo}");
                let t = Theme::from_toml(&toml).unwrap_or_else(|e| panic!("{ctx}: {e}\n{toml}"));
                assert!(graves(&t).is_empty(), "{ctx}: {:?}", graves(&t));
                assert_eq!(t.is_dark(), modo == "dark", "{ctx}");
                // Con la corrección automática no debe quedar ninguna advertencia.
                let (fijo, _) = Theme::from_toml_fixed(&toml).unwrap();
                assert!(fijo.contrast_warnings().is_empty(), "{ctx}: {:?}", fijo.contrast_warnings());
                assert_ne!(t.colors.accent, Color::TRANSPARENT);
                revisados += 1;
            }
        }
    }
    eprintln!("matugen real: {revisados} combinaciones semilla/modo/esquema revisadas");
}
